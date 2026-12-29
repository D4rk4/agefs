#![cfg(feature = "volume")]
use agefs::{
    checkpoint::Device,
    io::{Limits, Run, WriteModel},
    volume::*,
    Error, Policy, Result, BLOCK,
};
#[derive(Clone)]
struct Ram {
    stable: Vec<u8>,
    pending: Vec<(usize, Vec<u8>)>,
    events: usize,
    fail: usize,
    fault: u8,
    batches: Vec<(usize, usize)>,
    flushes: usize,
    zoned: bool,
}
impl Ram {
    fn new(n: usize) -> Self {
        Self {
            stable: vec![0; n * BLOCK],
            pending: vec![],
            events: 0,
            fail: usize::MAX,
            fault: 0,
            batches: vec![],
            flushes: 0,
            zoned: false,
        }
    }
    fn persist(&mut self, how: u8) {
        for (i, (offset, buf)) in self.pending.drain(..).rev().enumerate() {
            let size = match how {
                0 => 0,
                1 => buf.len(),
                2 if i % 2 == 0 => buf.len() / 2,
                3 => buf.len().min(37),
                _ => 0,
            };
            self.stable[offset..offset + size].copy_from_slice(&buf[..size]);
        }
    }
    fn hit(&mut self) -> bool {
        self.events += 1;
        self.events == self.fail
    }
    fn power_cut(mut self) -> Self {
        self.persist(self.fault);
        self.fail = usize::MAX;
        self
    }
}
impl Device for Ram {
    fn write_model(&self) -> WriteModel {
        if self.zoned {
            WriteModel::SequentialRequired
        } else {
            WriteModel::Random
        }
    }
    fn read(&mut self, b: u64, d: &mut [u8]) -> Result<()> {
        let p = b as usize * BLOCK;
        d.copy_from_slice(&self.stable[p..p + d.len()]);
        Ok(())
    }
    fn write(&mut self, b: u64, d: &[u8]) -> Result<()> {
        assert_eq!(d.len() % BLOCK, 0);
        self.pending.push((b as usize * BLOCK, d.to_vec()));
        if self.hit() {
            return Err(Error::Io);
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        self.flushes += 1;
        if self.hit() {
            return Err(Error::Io);
        }
        self.persist(1);
        Ok(())
    }
    fn submit(&mut self, runs: &[Run], buf: &[u8]) -> Result<()> {
        self.batches.push((runs.len(), buf.len() / BLOCK));
        let mut i = 0;
        for r in runs {
            let end = i + r.blocks as usize * BLOCK;
            self.write(r.block, &buf[i..end])?;
            i = end;
        }
        assert_eq!(i, buf.len());
        Ok(())
    }
}
fn format(n: usize, p: Policy) -> Volume<Ram> {
    Volume::format(
        Ram::new(n),
        n as u64,
        [8; 16],
        p,
        Limits::WYSE,
        (500, 100),
        0,
    )
    .unwrap()
}
fn mount(disk: Ram) -> Result<Volume<Ram>> {
    let n = (disk.stable.len() / BLOCK) as u64;
    Volume::open(disk, n, Limits::WYSE, true)
}
fn contents(v: &mut Volume<Ram>, p: &[u8]) -> Vec<u8> {
    let id = v.lookup(p).unwrap();
    let mut data = vec![0; v.attr(id).unwrap().size as usize];
    assert_eq!(v.read(id, 0, &mut data).unwrap(), data.len());
    data
}
#[test]
fn nested_sparse_links_and_reuse() {
    for policy in [Policy::Off, Policy::Zle, Policy::Zstd] {
        if policy == Policy::Zstd && !cfg!(feature = "host-zstd") {
            continue;
        }
        let mut v = format(256, policy);
        let id = v
            .transaction(42, |t| {
                t.create(b"/a", true, 0o755, 1, 1)?;
                t.create(b"/a/b", true, 0o750, 1, 1)?;
                let id = t.create(b"/a/b/f", false, 0o644, 42, 99)?;
                t.write(id, 4091, &vec![12; 17100])?;
                t.write(id, 65000, b"x")?;
                t.link(id, b"/link")?;
                t.rename(b"/a/b", b"/moved", false)?;
                Ok(id)
            })
            .unwrap();
        let mut v = mount(v.into_device()).unwrap();
        assert_eq!(v.attr(id).unwrap().links, 2);
        assert_eq!(v.attr(ROOT).unwrap().links, 4);
        assert_eq!(v.lookup(b"/moved/f").unwrap(), id);
        let mut expected = vec![0; 65001];
        expected[4091..21191].fill(12);
        expected[65000] = b'x';
        assert_eq!(contents(&mut v, b"/link"), expected);
        assert_eq!(
            v.transaction(44, |t| t.rename(b"/moved", b"/moved/bad", false)),
            Err(Error::Invalid)
        );
        assert_eq!(
            v.transaction(44, |t| t.remove(b"/moved", true)),
            Err(Error::NotEmpty)
        );
        v.transaction(44, |t| {
            t.remove(b"/link", false)?;
            t.truncate(id, 4100)?;
            t.truncate(id, 32000)?;
            t.write(id, 8191, b"ok")
        })
        .unwrap();
        expected.truncate(4100);
        expected.resize(32000, 0);
        expected[8191..8193].copy_from_slice(b"ok");
        assert_eq!(contents(&mut v, b"/moved/f"), expected);
        for i in 1..=90 {
            v.transaction(i, |t| t.write(id, 0, &[i as u8; 5000]))
                .unwrap();
        }
        let mut v = mount(v.into_device()).unwrap();
        assert_eq!(v.attr(id).unwrap().links, 1);
        assert_eq!(contents(&mut v, b"/moved/f")[0], 90);
    }
}
#[test]
fn catalog_spans_index_pages() {
    let mut v = format(1024, Policy::Off);
    v.transaction(1, |t| {
        for i in 0..6000 {
            t.create(format!("/entry-{i:08}").as_bytes(), false, 0o640, 1, 2)?;
        }
        Ok(())
    })
    .unwrap();
    let v = mount(v.into_device()).unwrap();
    assert_eq!(v.list(ROOT).unwrap().count(), 6000);
    assert_eq!(v.lookup(b"/entry-00005999").unwrap(), 6001);
}
#[test]
fn no_space_does_not_publish() {
    let mut v = format(40, Policy::Off);
    let g = v.generation();
    assert_eq!(
        v.transaction(0, |t| {
            let id = t.create(b"/huge", false, 0o600, 1, 1)?;
            t.write(id, 0, &vec![1; BLOCK * 41])
        }),
        Err(Error::Exhausted)
    );
    assert_eq!(v.generation(), g);
    assert_eq!(v.lookup(b"/huge"), Err(Error::NotFound));
    let v = mount(v.into_device().power_cut()).unwrap();
    assert_eq!(v.generation(), g);
    assert!(v.healthy());
}
fn update(v: &mut Volume<Ram>) -> Result<()> {
    v.transaction(7, |t| {
        let id = t.lookup(b"/old")?;
        t.write(id, 0, &vec![9; 43 * BLOCK + 37])?;
        t.rename(b"/old", b"/new", false)?;
        t.create(b"/dir", true, 0o755, 1, 1)?;
        Ok(())
    })
}
#[test]
fn all_power_cuts_preserve_a_whole_namespace() {
    let mut v = format(256, Policy::Off);
    v.transaction(6, |t| {
        let id = t.create(b"/old", false, 0o600, 1, 1)?;
        t.write(id, 0, b"previous")
    })
    .unwrap();
    let old = v.generation();
    let base = v.into_device();
    let mut trial = mount(base.clone()).unwrap();
    update(&mut trial).unwrap();
    let complete = trial.into_device();
    let events = complete.events - base.events;
    assert!(events >= 6);
    assert_eq!(complete.flushes - base.flushes, 2);
    assert!(complete.batches.iter().any(|&(n, b)| n >= 2 && b > 16));
    let mut cases = 0;
    for cut in 1..=events + 1 {
        for fault in 0..4 {
            let mut d = base.clone();
            d.fail = d.events + cut;
            d.fault = fault;
            let mut v = mount(d).unwrap();
            let ok = update(&mut v).is_ok();
            assert_eq!(ok, cut > events);
            let mut recovered = mount(v.into_device().power_cut()).unwrap();
            if recovered.generation() == old {
                assert!(!ok);
                assert_eq!(contents(&mut recovered, b"/old"), b"previous");
                assert!(recovered.lookup(b"/new").is_err());
                assert!(recovered.lookup(b"/dir").is_err());
            } else {
                assert_eq!(recovered.generation(), old + 1);
                assert_eq!(contents(&mut recovered, b"/new"), vec![9; 43 * BLOCK + 37]);
                assert!(recovered.lookup(b"/old").is_err());
                assert!(recovered.lookup(b"/dir").is_ok());
            }
            let g = recovered.generation();
            assert_eq!(mount(recovered.into_device()).unwrap().generation(), g);
            cases += 1;
        }
    }
    println!("power-cut states tested: {cases}");
}
#[test]
fn corruption_scrub_and_repair() {
    let mut v = format(128, Policy::Off);
    v.transaction(3, |t| {
        let id = t.create(b"/bad", false, 0o644, 0, 0)?;
        t.write(id, 0, &[0x5d; BLOCK])
    })
    .unwrap();
    let mut d = v.into_device();
    let offset = d
        .stable
        .chunks_exact(BLOCK)
        .position(|b| b.iter().all(|&x| x == 0x5d))
        .unwrap()
        * BLOCK;
    d.stable[offset] ^= 1;
    let mut fast = Volume::open(d.clone(), 128, Limits::WYSE, false).unwrap();
    assert_eq!(fast.read(2, 0, &mut [0; 12]), Err(Error::Corrupt));
    let mut v = mount(d).unwrap();
    assert!(!v.healthy());
    assert_eq!(v.lookup(b"/bad"), Err(Error::NotFound));
    v.repair().unwrap();
    let mut disk = v.into_device();
    assert!(mount(disk.clone()).unwrap().healthy());
    disk.stable[200] ^= 1;
    disk.stable[BLOCK + 200] ^= 1;
    assert!(matches!(mount(disk), Err(Error::Corrupt)));
}

#[test]
fn chaos_against_memory_model() {
    // Reproducible across hosts, including the CI worker.
    let mut seed = 0xceb5_9a79_9aab_4415u64;
    let mut rng = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut v = format(160, Policy::Zle);
    let id = v
        .transaction(0, |t| t.create(b"/a", false, 0o644, 42, 99))
        .unwrap();
    let mut expected = Vec::new();
    let mut name = b"/a".as_slice();
    let mut cuts = 0;
    for step in 1..=512 {
        let mut disk = v.into_device();
        disk.fail = disk.events + (rng() % 8) as usize + 1;
        disk.fault = (rng() % 4) as u8;
        v = mount(disk).unwrap();
        let old = v.generation();
        let other = if name == b"/a" { b"/b" } else { b"/a" };
        let mut next = expected.clone();
        let truncate = rng() % 3 == 0;
        let off = (rng() % 65536) as usize;
        let bytes: Vec<_> = (0..rng() % 9000 + 1).map(|_| rng() as u8).collect();
        if truncate {
            next.resize(off, 0);
        } else {
            next.resize(next.len().max(off + bytes.len()), 0);
            next[off..off + bytes.len()].copy_from_slice(&bytes);
        }
        let result = v.transaction(step, |t| {
            if truncate {
                t.truncate(id, off as u64)?
            } else {
                t.write(id, off as u64, &bytes)?
            }
            t.rename(name, other, false)
        });
        if result.is_err() {
            assert_eq!(result, Err(Error::Io));
            cuts += 1;
        }
        v = mount(v.into_device().power_cut()).unwrap();
        if v.generation() == old + 1 {
            expected = next;
            name = other;
        } else {
            assert_eq!(v.generation(), old);
            assert!(result.is_err());
        }
        assert_eq!(v.list(ROOT).unwrap().count(), 1);
        assert_eq!(contents(&mut v, name), expected, "step {step}");
    }
    assert!(cuts > 100);
    println!("chaos: 512 transactions, {cuts} injected I/O failures");
}

fn reseal(d: &mut Ram, slot: usize) {
    let h = &mut d.stable[slot * BLOCK..(slot + 1) * BLOCK];
    let sum = agefs::integrity::hash(&h[..4064]);
    h[4064..].copy_from_slice(&sum);
}
fn u64at(d: &Ram, pos: usize) -> usize {
    u64::from_le_bytes(d.stable[pos..pos + 8].try_into().unwrap()) as usize
}
fn block_digest(d: &mut Ram, block: usize, location: usize) {
    let digest = agefs::integrity::hash(&d.stable[block * BLOCK..(block + 1) * BLOCK]);
    d.stable[location..location + 32].copy_from_slice(&digest)
}
#[test]
fn headers_and_modes() {
    let mut v = format(48, Policy::Off);
    assert_eq!(v.inode_count(), 1);
    assert_eq!(v.uuid(), [8; 16]);
    v.repair().unwrap();
    let base = v.into_device();
    let open = |n, limits| Volume::open(base.clone(), n, limits, false);
    assert!(matches!(open(0, Limits::SMR), Err(Error::Invalid)));
    assert!(matches!(open(47, Limits::SMR), Err(Error::Invalid)));
    for limits in [
        Limits {
            depth: 0,
            ..Limits::SMR
        },
        Limits {
            segments: 0,
            ..Limits::WYSE
        },
        Limits {
            blocks: 0,
            ..Limits::HIGH_IOPS
        },
    ] {
        assert!(matches!(open(48, limits), Err(Error::Invalid)));
    }
    assert!(matches!(
        Volume::format(
            base.clone(),
            48,
            [9; 16],
            Policy::Off,
            Limits::WYSE,
            (0, 0),
            0
        ),
        Err(Error::Exists)
    ));
    for byte in [5, 6, 7, 72, 120, 168] {
        let mut d = base.clone();
        d.stable[BLOCK + byte] = 9;
        reseal(&mut d, 1);
        assert!(matches!(mount(d), Err(Error::Unsupported)), "byte {byte}");
    }
    for byte in [8, 24] {
        let mut d = base.clone();
        d.stable[BLOCK + byte] = 99;
        reseal(&mut d, 1);
        assert!(matches!(mount(d), Err(Error::Corrupt)));
    }
    for slot in 0..2 {
        for byte in [4, 8, 40, 48] {
            let mut d = base.clone();
            d.stable[slot * BLOCK + byte] = if byte == 4 { 3 } else { 0 };
            reseal(&mut d, slot);
            assert!(!mount(d).unwrap().healthy());
        }
    }
    let mut d = base.clone();
    d.stable[BLOCK + 64] = 128;
    reseal(&mut d, 1);
    let mut v = mount(d).unwrap();
    assert_eq!(v.repair(), Err(Error::ReadOnly));
    assert_eq!(v.transaction(8, |_| Ok(())), Err(Error::ReadOnly));
    let mut d = base;
    d.stable[BLOCK + 3] ^= 2;
    assert!(
        !mount(d).unwrap().healthy(),
        "torn magic must not disable the valid root"
    );
}

#[test]
fn wrong_catalog_pointers() {
    let base = format(64, Policy::Off).into_device();
    let pos = u64at(&base, 128);
    for value in [0, 1, 100, pos, 4] {
        let mut disk = base.clone();
        let start = pos * BLOCK + 40;
        disk.stable[start..start + 8].copy_from_slice(&(value as u64).to_le_bytes());
        for slot in 0..2 {
            block_digest(&mut disk, pos, slot * BLOCK + 136);
            reseal(&mut disk, slot);
        }
        assert!(matches!(mount(disk), Err(Error::Corrupt)));
    }
    let mut disk = base;
    disk.stable[pos * BLOCK] = 1;
    for slot in 0..2 {
        block_digest(&mut disk, pos, slot * BLOCK + 136);
        reseal(&mut disk, slot);
    }
    assert!(matches!(mount(disk), Err(Error::Corrupt)));
}

#[test]
fn namespace_error_paths_and_atomic_replace() {
    let mut v = format(80, Policy::Off);
    let file = v
        .transaction(0, |t| {
            let id = t.create(b"/a", false, 0o777, 5, 6)?;
            t.create(b"/b", false, 0o644, 42, 99)?;
            t.write(id, 0, b"")?;
            t.write(id, 0, b"keep")?;
            Ok(id)
        })
        .unwrap();
    assert_eq!(v.read(ROOT, 0, &mut [0]), Err(Error::IsDirectory));
    assert_eq!(v.lookup(b"/.."), Err(Error::Invalid));
    assert_eq!(v.lookup(b"/a/b"), Err(Error::NotDirectory));
    assert_eq!(
        v.transaction(1, |t| t.create(b"/a", false, 0, 0, 0)),
        Err(Error::Exists)
    );
    assert_eq!(
        v.transaction(1, |t| t.create(b"/.", false, 0, 0, 0)),
        Err(Error::Invalid)
    );
    assert_eq!(
        v.transaction(1, |t| t.link(ROOT, b"/c")),
        Err(Error::IsDirectory)
    );
    assert_eq!(
        v.transaction(1, |t| t.remove(b"/a", true)),
        Err(Error::NotDirectory)
    );
    assert_eq!(
        v.transaction(1, |t| t.write(ROOT, 0, b"")),
        Err(Error::IsDirectory)
    );
    assert_eq!(
        v.transaction(1, |t| t.truncate(ROOT, 0)),
        Err(Error::IsDirectory)
    );
    assert_eq!(
        v.transaction(1, |t| t.truncate(file, u64::MAX)),
        Err(Error::TooLarge)
    );
    assert_eq!(
        v.transaction(1, |t| t.write(file, u64::MAX, b"x")),
        Err(Error::TooLarge)
    );
    assert_eq!(
        v.transaction(1, |t| t.rename(b"/a", b"/b", true)),
        Err(Error::Exists)
    );
    v.transaction(2, |t| t.rename(b"/a", b"/a", false)).unwrap();
    v.transaction(3, |t| t.rename(b"/a", b"/b", false)).unwrap();
    assert_eq!(contents(&mut v, b"/b"), b"keep");
    assert_eq!(v.inode_count(), 2);
    let mut d = v.into_device();
    d.fail = d.events + 1;
    let mut v = mount(d).unwrap();
    assert_eq!(v.sync(), Err(Error::Io));
    assert_eq!(v.sync(), Err(Error::Io));
    assert_eq!(v.transaction(1, |_| Ok(())), Err(Error::ReadOnly));
}

#[test]
fn named_streams_follow_inode_and_recover_with_base() {
    let mut v = format(256, Policy::Zle);
    let id = v
        .transaction(1, |t| {
            let id = t.create(b"/setup.exe", false, 0o644, 1, 1)?;
            t.link(id, b"/other")?;
            t.write(id, 0, b"MZ")?;
            Ok(id)
        })
        .unwrap();
    let base = v.into_device();
    let add = |v: &mut Volume<Ram>| {
        v.transaction(2, |t| {
            let stream = t.create_stream(id, b"Zone.Identifier")?;
            t.write(stream, 0, b"[ZoneTransfer]\r\nZoneId=3")?;
            let large = t.create_stream(id, b"metadata")?;
            t.write(large, 16383, &[42; 17000])?;
            t.rename(b"/setup.exe", b"/renamed", false)
        })
    };
    let mut trial = mount(base.clone()).unwrap();
    add(&mut trial).unwrap();
    let disk = trial.into_device();
    for cut in 1..=disk.events - base.events {
        for fault in 0..4 {
            let mut d = base.clone();
            d.fail = d.events + cut;
            d.fault = fault;
            let mut v = mount(d).unwrap();
            assert!(add(&mut v).is_err());
            let v = mount(v.into_device().power_cut()).unwrap();
            let new = v.lookup(b"/renamed").is_ok();
            assert_eq!(v.streams(id).unwrap().count(), if new { 2 } else { 0 });
            assert_eq!(v.lookup(b"/setup.exe").is_ok(), !new);
        }
    }
    let mut v = mount(disk).unwrap();
    assert_eq!(v.list(ROOT).unwrap().count(), 2);
    assert_eq!(v.lookup(b"/other").unwrap(), id);
    assert_eq!(v.lookup(b"/renamed").unwrap(), id);
    assert_eq!(
        v.transaction(3, |t| t.create_stream(id, b"metadata")),
        Err(Error::Exists)
    );
    assert_eq!(
        v.transaction(3, |t| t.create_stream(id, b"bad:name")),
        Err(Error::Invalid)
    );
    let meta = v.stream(id, b"metadata").unwrap();
    assert_eq!(
        v.transaction(3, |t| t.create_stream(meta, b"nested")),
        Err(Error::Invalid)
    );
    assert_eq!(
        v.transaction(3, |t| t.link(meta, b"/leak")),
        Err(Error::Invalid)
    );
    v.transaction(4, |t| {
        t.truncate(id, 0)?;
        t.write(id, 0, b"new")?;
        t.remove(b"/renamed", false)
    })
    .unwrap();
    assert_eq!(contents(&mut v, b"/other"), b"new");
    let mut data = [0; 300];
    let sid = v.stream(id, b"Zone.Identifier").unwrap();
    let n = v.read(sid, 0, &mut data).unwrap();
    assert_eq!(&data[..n], b"[ZoneTransfer]\r\nZoneId=3");
    assert_eq!(v.read(meta, 16383, &mut data).unwrap(), 300);
    assert_eq!(data, [42; 300]);
    v.transaction(5, |t| t.remove_stream(id, b"metadata"))
        .unwrap();
    assert_eq!(v.attr(meta), Err(Error::NotFound));
    v.transaction(6, |t| t.remove(b"/other", false)).unwrap();
    let v = mount(v.into_device()).unwrap();
    assert_eq!(v.inode_count(), 1);
    assert_eq!(v.attr(sid), Err(Error::NotFound));
}
fn nt_table() -> [u16; 65536] {
    std::array::from_fn(|i| {
        if i <= 127 {
            (i as u8).to_ascii_uppercase() as u16
        } else {
            i as u16
        }
    })
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[test]
fn nt_streams_have_independent_handles_and_one_owner() {
    use agefs::windows::{Disposition::*, Fault::*, Session};
    let mut v = format(128, Policy::Zle);
    let id = v
        .transaction(1, |t| {
            t.create(b"/Dir", true, 0o700, 0, 0)?;
            let id = t.create(b"/Dir/Data", false, 0o600, 0, 0)?;
            t.link(id, b"/Alias")?;
            Ok(id)
        })
        .unwrap();
    let table = nt_table();
    let mut w = Session::new(v, &table);
    let base = wide(r"\dir\data::$DATA");
    let stream = wide(r"\ALIAS:Zone.Identifier:$data");
    let short = wide(r"\DIR\DATA:zone.identifier");
    let b = w.open(&base, 3, 7, Existing, 2).unwrap();
    let s = w.open(&stream, 3, 0, New, 2).unwrap();
    assert_eq!(w.file_id(s), Ok(id));
    w.write(b, 0, b"BASE", 3).unwrap();
    w.write(s, 0, b"zone", 4).unwrap();
    assert_eq!(w.volume().attr(id).unwrap().mtime, 4);
    assert_eq!(w.open(&short, 2, 7, Overwrite, 5), Err(SharingViolation));
    assert_eq!(
        w.open(&base, 0x10000, 7, Existing, 5),
        Err(SharingViolation)
    );
    assert_eq!(w.open(&short, 1, 7, New, 5), Err(Fs(Error::Exists)));
    let m = w.open(&short, 0x80, 0, Existing, 5).unwrap();
    let mut buf = [0; 4];
    assert_eq!(w.read(m, 0, &mut buf), Err(AccessDenied));
    assert_eq!(w.write(m, 0, b"x", 5), Err(AccessDenied));
    assert_eq!(w.delete_on_close(m), Err(AccessDenied));
    w.close(m, 5).unwrap();
    w.close(s, 6).unwrap();
    let a = w.open(&short, 4, 7, OpenOrCreate, 6).unwrap();
    w.write(a, 0, b"!", 7).unwrap();
    w.close(a, 7).unwrap();
    let s = w.open(&short, 0x10001, 7, Existing, 7).unwrap();
    let other = w.open(&stream, 1, 7, Existing, 7).unwrap();
    assert_eq!(w.read(s, 0, &mut buf), Ok(4));
    assert_eq!(&buf, b"zone");
    assert_eq!(w.read(s, 4, &mut buf), Ok(1));
    assert_eq!(buf[0], b'!');
    w.delete_on_close(s).unwrap();
    w.close(s, 8).unwrap();
    assert_eq!(w.open(&short, 1, 7, Existing, 8), Err(DeletePending));
    w.close(other, 9).unwrap();
    assert_eq!(w.open(&stream, 1, 7, Existing, 9), Err(Fs(Error::NotFound)));
    assert_eq!(w.read(b, 0, &mut buf), Ok(4));
    assert_eq!(&buf, b"BASE");
    w.close(b, 9).unwrap();
    assert_eq!(w.close(b, 10), Err(BadHandle));
    let s = w.open(&stream, 1, 7, OpenOrCreate, 10).unwrap();
    let d = w.open(&base, 0x10000, 7, Existing, 10).unwrap();
    assert_eq!(w.open(&short, 1, 3, Existing, 10), Err(SharingViolation));
    w.delete_on_close(d).unwrap();
    w.close(d, 11).unwrap();
    assert_eq!(w.open(&short, 1, 7, Existing, 11), Err(DeletePending));
    w.close(s, 12).unwrap();
    assert_eq!(w.volume().lookup(b"/Dir/Data"), Err(Error::NotFound));
    assert_eq!(w.volume().attr(id).unwrap().links, 1);
    assert!(w.into_volume().stream(id, b"Zone.Identifier").is_ok());
}
#[test]
fn nt_paths_do_not_alias_invalid_or_ambiguous_names() {
    use agefs::windows::{Disposition::*, Fault::*, Session};
    let mut v = format(128, Policy::Off);
    v.transaction(0, |t| {
        for p in [b"/Name", b"/name"] {
            t.create(p, false, 0o600, 0, 0)?;
        }
        t.create(b"/dir", true, 0o700, 0, 0)?;
        Ok(())
    })
    .unwrap();
    let table = nt_table();
    let mut w = Session::new(v, &table);
    for p in [
        r"relative",
        r"\name",
        r"\",
        r"\dir\",
        r"\a:",
        r"\a:s:$INDEX_ALLOCATION",
        r"\a:s:$DATA:more",
        r"\a::",
        r"\a:s\b",
        r"\..",
        r"\a\b",
        r"\a/b",
        r"\dir",
        r"\:s",
    ] {
        assert!(w.open(&wide(p), 1, 7, Existing, 0).is_err(), "{p}");
    }
    assert!(w.open(&[92, 0xd800], 1, 7, Existing, 0).is_err());
    let p = wide(r"\dir:$DATA:$DATA");
    assert_eq!(w.open(&p, 2, 7, Overwrite, 0), Err(Fs(Error::NotFound)));
    let h = w.open(&p, 3, 7, New, 0).unwrap();
    w.write(h, 0, b"abc", 1).unwrap();
    w.close(h, 2).unwrap();
    assert_eq!(w.open(&p, 4, 7, Overwrite, 2), Err(AccessDenied));
    let h = w.open(&p, 3, 7, Overwrite, 3).unwrap();
    assert_eq!(w.read(h, 0, &mut [0; 1]), Ok(0));
    w.close(h, 4).unwrap();
}

#[test]
fn incompatible_media_and_capacity_reserve() {
    let mut d = Ram::new(32);
    d.stable[..4].copy_from_slice(b"AGE1");
    assert!(matches!(mount(d), Err(Error::Unsupported)));
    let mut d = Ram::new(32);
    d.zoned = true;
    let new = |d, p| Volume::format(d, 32, [1; 16], p, Limits::WYSE, (0, 0), 0);
    assert!(matches!(new(d, Policy::Off), Err(Error::ReadOnly)));
    #[cfg(not(feature = "host-zstd"))]
    assert!(matches!(
        new(Ram::new(32), Policy::Zstd),
        Err(Error::Unsupported)
    ));
    let mut v = format(32, Policy::Off);
    let room = v.free_blocks() as usize;
    let old = v.generation();
    assert_eq!(
        v.transaction(2, |t| {
            let id = t.create(b"/full", false, 0, 0, 0)?;
            t.write(id, 0, &vec![1; (room - 2) * BLOCK])
        }),
        Err(Error::Exhausted)
    );
    assert_eq!(v.generation(), old);
    assert_eq!(v.lookup(b"/full"), Err(Error::NotFound));
}
#[test]
fn fallback_preserves_readonly_when_new_payload_is_damaged() {
    let mut v = format(64, Policy::Zle);
    v.transaction(1, |t| {
        let id = t.create(b"/x", false, 0, 0, 0)?;
        t.write(id, 0, b"not-zero")
    })
    .unwrap();
    let mut d = v.into_device();
    let slot = if u64at(&d, 8) > u64at(&d, BLOCK + 8) {
        0
    } else {
        1
    };
    let index = u64at(&d, slot * BLOCK + 128);
    let page = u64at(&d, index * BLOCK + 40);
    let record = u64at(&d, page * BLOCK + 16 + 56 + 10 + 56 + 8);
    d.stable[record * BLOCK] ^= 1;
    d.stable[slot * BLOCK + 64] = 1;
    reseal(&mut d, slot);
    let mut fast = Volume::open(d.clone(), 64, Limits::WYSE, false).unwrap();
    assert_eq!(fast.read(2, 0, &mut [0; 8]), Err(Error::Corrupt));
    let mut scrub = mount(d).unwrap();
    assert!(!scrub.healthy());
    assert_eq!(scrub.repair(), Err(Error::ReadOnly));
}
#[test]
fn nonzero_tail_is_invalid_even_after_rehash() {
    let mut v = format(64, Policy::Off);
    v.transaction(1, |t| {
        let id = t.create(b"/x", false, 0, 0, 0)?;
        t.write(id, 0, b"old")
    })
    .unwrap();
    let mut d = v.into_device();
    let slot = if u64at(&d, 8) > u64at(&d, BLOCK + 8) {
        0
    } else {
        1
    };
    let index = u64at(&d, slot * BLOCK + 128);
    let page = u64at(&d, index * BLOCK + 40);
    let entry = page * BLOCK + 16 + 56 + 10 + 56;
    let record = u64at(&d, entry + 8);
    d.stable[record * BLOCK + 8] = 1;
    block_digest(&mut d, record, entry + 21);
    block_digest(&mut d, page, index * BLOCK + 48);
    block_digest(&mut d, index, slot * BLOCK + 136);
    reseal(&mut d, slot);
    assert!(Volume::open(d.clone(), 64, Limits::WYSE, false)
        .unwrap()
        .healthy());
    assert!(!mount(d).unwrap().healthy());
}
#[test]
fn io_failure_stops_publication_until_remount() {
    let mut d = format(64, Policy::Off).into_device();
    d.fail = d.events + 1;
    let mut v = mount(d).unwrap();
    assert_eq!(
        v.transaction(3, |t| t.create(b"/never", false, 0, 0, 0)),
        Err(Error::Io)
    );
    assert!(v.read_only());
    assert_eq!(v.sync(), Err(Error::Io));
    assert_eq!(v.transaction(4, |_| Ok(())), Err(Error::ReadOnly));
}
#[test]
fn delete_both_on_last_stream_and_discard_dirty_records() {
    use agefs::windows::{Disposition::Existing, Session};
    let mut v = format(128, Policy::Off);
    let id = v
        .transaction(1, |t| {
            let id = t.create(b"/owner", false, 0, 0, 0)?;
            t.create_stream(id, b"keep")?;
            let temp = t.create_stream(id, b"temp")?;
            t.write(temp, 0, b"not persisted")?;
            t.write(id, 0, b"YES")?;
            t.remove_stream(id, b"temp")?;
            Ok(id)
        })
        .unwrap();
    assert_eq!(contents(&mut v, b"/owner"), b"YES");
    assert_eq!(v.lookup(b"relative"), Err(Error::Invalid));
    assert_eq!(
        v.transaction(2, |tx| tx.link(id, b"/owner")),
        Err(Error::Exists)
    );
    assert_eq!(
        v.transaction(2, |tx| tx.remove(b"/owner", true)),
        Err(Error::NotDirectory)
    );
    assert_eq!(
        v.transaction(2, |tx| tx.remove(b"/", false)),
        Err(Error::Invalid)
    );
    let table = nt_table();
    let mut nt = Session::new(v, &table);
    let b = nt.open(&wide(r"\owner"), 0x10000, 7, Existing, 2).unwrap();
    let s = nt
        .open(&wide(r"\owner:keep"), 0x10000, 7, Existing, 2)
        .unwrap();
    nt.delete_on_close(s).unwrap();
    nt.delete_on_close(b).unwrap();
    nt.close(b, 3).unwrap();
    nt.close(s, 3).unwrap();
    assert_eq!(nt.volume().inode_count(), 1);
    assert_eq!(nt.volume().lookup(b"/owner"), Err(Error::NotFound));
}

#[test]
fn nt_failed_last_close_does_not_forget_handle_or_publish_unlink() {
    use agefs::windows::{Disposition::Existing, Fault, Session};
    let mut v = format(64, Policy::Off);
    let id = v
        .transaction(1, |t| {
            t.create(b"/dir", true, 0o700, 0, 0)?;
            t.create(b"/dir/name", false, 0, 0, 0)
        })
        .unwrap();
    assert_eq!(
        v.transaction(2, |tx| tx.remove(b"/dir", false)),
        Err(Error::IsDirectory)
    );
    let mut d = v.into_device();
    d.fail = d.events + 1;
    let table = nt_table();
    let mut nt = Session::new(mount(d).unwrap(), &table);
    let h = nt
        .open(&wide(r"\dir\name"), 0x10000, 7, Existing, 3)
        .unwrap();
    nt.delete_on_close(h).unwrap();
    assert_eq!(nt.close(h, 4), Err(Fault::Fs(Error::Io)));
    assert_eq!(nt.file_id(h), Ok(id));
    let v = mount(nt.into_volume().into_device().power_cut()).unwrap();
    assert_eq!(v.lookup(b"/dir/name"), Ok(id));
}
#[test]
fn nt_share_delete_and_bad_stream_types() {
    use agefs::windows::{Disposition::Existing, Fault, Session};
    let mut v = format(64, Policy::Off);
    v.transaction(0, |t| {
        let id = t.create(b"/owner", false, 0, 0, 0)?;
        t.create_stream(id, b"ads")
    })
    .unwrap();
    let table = nt_table();
    let mut nt = Session::new(v, &table);
    let base = wide(r"\owner");
    let named = wide(r"\owner:ads");
    for p in [
        r"\owner:ads:$INDEX_ALLOCATION",
        r"\owner:ads:$DATA:more",
        r"\owner::$BAD",
    ] {
        assert_eq!(
            nt.open(&wide(p), 1, 7, Existing, 1),
            Err(Fault::Fs(Error::Unsupported))
        );
    }
    let h = nt.open(&base, 0x10000, 7, Existing, 2).unwrap();
    assert_ne!(h, 0, "null is never a handle");
    let meta = nt.open(&named, 0x80, 0, Existing, 2).unwrap();
    nt.close(h, 2).unwrap();
    let h = nt.open(&base, 0x10000, 7, Existing, 3).unwrap();
    nt.close(meta, 3).unwrap();
    nt.close(h, 3).unwrap();
}
#[test]
fn reject_malformed_compressed_record_with_valid_digest() {
    let mut v = format(64, Policy::Zle);
    v.transaction(1, |t| {
        let id = t.create(b"/x", false, 0, 0, 0)?;
        t.write(id, 0, b"start")
    })
    .unwrap();
    let mut d = v.into_device();
    let slot = if u64at(&d, 8) > u64at(&d, BLOCK + 8) {
        0
    } else {
        1
    };
    let index = u64at(&d, slot * BLOCK + 128);
    let page = u64at(&d, index * BLOCK + 40);
    let entry = page * BLOCK + 16 + 56 + 10 + 56;
    let block = u64at(&d, entry + 8);
    assert_eq!(d.stable[entry + 20], 2);
    d.stable[block * BLOCK] = 0x7f;
    d.stable[entry + 16..entry + 20].copy_from_slice(&1u32.to_le_bytes());
    let digest = agefs::integrity::hash(&[0x7f]);
    d.stable[entry + 21..entry + 53].copy_from_slice(&digest);
    block_digest(&mut d, page, index * BLOCK + 48);
    block_digest(&mut d, index, slot * BLOCK + 136);
    reseal(&mut d, slot);
    let mut fast = Volume::open(d.clone(), 64, Limits::WYSE, false).unwrap();
    assert_eq!(fast.read(2, 0, &mut [0; 5]), Err(Error::Corrupt));
    assert!(!mount(d).unwrap().healthy());
}
