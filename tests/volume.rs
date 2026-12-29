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
        WriteModel::Random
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
