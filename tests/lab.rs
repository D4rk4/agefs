use agefs::{checkpoint::*, windows::*, *};
#[derive(Clone)]
struct Disk(Vec<u8>, usize);
impl Device for Disk {
    fn write_model(&self) -> io::WriteModel {
        io::WriteModel::Random
    }
    fn read(&mut self, b: u64, d: &mut [u8]) -> Result<()> {
        let p = b as usize * BLOCK;
        d.copy_from_slice(&self.0[p..p + d.len()]);
        Ok(())
    }
    fn write(&mut self, b: u64, d: &[u8]) -> Result<()> {
        let p = b as usize * BLOCK;
        if self.1 == 0 {
            let n = if b < 2 { 17 } else { d.len() / 2 };
            self.0[p..p + n].copy_from_slice(&d[..n]);
            return Err(Error::Io);
        }
        self.1 -= 1;
        self.0[p..p + d.len()].copy_from_slice(d);
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        self.1 = self.1.checked_sub(1).ok_or(Error::Io)?;
        Ok(())
    }
}
#[test]
fn crash() {
    let mut disk = Disk(vec![0; 34 * BLOCK], 100);
    let mut head = Head::blank();
    let (mut h, mut s, mut out) = ([0; BLOCK], [0; MAX], [0; MAX]);
    for i in 1..=2 {
        head.commit(&mut disk, &[i; MAX], Policy::Off, &mut s, &mut h)
            .unwrap();
    }
    for cut in 0..=4 {
        let mut copy = disk.clone();
        copy.1 = cut;
        let mut next = head;
        assert_eq!(
            next.commit(&mut copy, &[3; MAX], Policy::Off, &mut s, &mut h)
                .is_ok(),
            cut == 4
        );
        let (mounted, n) = mount(&mut copy, &mut out, &mut s, &mut h).unwrap();
        assert_eq!(n, MAX);
        assert_eq!(mounted.generation(), if cut < 3 { 2 } else { 3 });
        assert_eq!(out, [mounted.generation() as u8; MAX]);
    }
    disk.0[18 * BLOCK] ^= 1;
    assert_eq!(
        mount(&mut disk, &mut out, &mut s, &mut h)
            .unwrap()
            .0
            .generation(),
        1
    );
    assert_eq!(out, [1; MAX]);
}
#[test]
fn records() {
    assert_eq!(crc32c(b"123456789"), 0xe3069283);
    let mut scratch = [0; MAX];
    let mut out = [0; MAX];
    for step in [1, 2, 3, 7, 127, 128, 129, 512, 4096, 65536] {
        let mut src = [0; MAX];
        for i in (0..MAX).step_by(step) {
            src[i] = 1;
        }
        for policy in [Policy::Off, Policy::Zle, Policy::Zstd] {
            if !cfg!(feature = "host-zstd") && policy == Policy::Zstd {
                continue;
            }
            let (codec, data) = encode(&src, policy, &mut scratch).unwrap();
            assert!(codec == Codec::Raw || physical(data.len()) < MAX);
            if step == 1 && policy == Policy::Zle {
                assert_eq!(codec, Codec::Raw)
            }
            if step == 512 && policy == Policy::Zle {
                assert_eq!(codec, Codec::Zle)
            }
            if step == 1 && policy == Policy::Zstd {
                assert_eq!(codec, Codec::Zstd)
            }
            decode(codec, data, &mut out).unwrap();
            assert_eq!(out, src);
        }
    }
    assert_eq!(
        encode(&[0; BLOCK], Policy::Zle, &mut []).unwrap().0,
        Codec::Hole
    );
    assert!(decode(Codec::Zle, &[127], &mut out).is_err());
    assert!(decode(Codec::Zle, &[255; 513], &mut out).is_err());
    assert!(decode(Codec::Zstd, &[0; 8], &mut out).is_err());
}
#[test]
fn sharing() {
    let a = Open {
        access: READ,
        share: READ | WRITE,
    };
    let b = Open {
        access: WRITE,
        share: WRITE,
    };
    assert!(!a.compatible(b));
    assert!(!b.compatible(a));
    assert!(!a.compatible(Open {
        access: DELETE,
        share: 7
    }));
    assert!(a.compatible(Open {
        access: WRITE,
        share: READ
    }));
    let mut table = std::array::from_fn(|i| i as u16);
    table[97] = 65;
    assert!(compare(&[97], &[65], &table, false).is_eq());
    assert!(!compare(&[97], &[65], &table, true).is_eq());
}
#[test]
fn remount_compressed() {
    let mut disk = Disk(vec![0; 34 * BLOCK], 100);
    let mut head = Head::blank();
    let (mut h, mut s, mut out) = ([0; BLOCK], [0; MAX], [0; MAX]);
    for p in [Policy::Zle, Policy::Zstd] {
        if !cfg!(feature = "host-zstd") && p == Policy::Zstd {
            continue;
        }
        for value in [7, 0, 9] {
            let mut src = [0; 16384];
            src[..1024].fill(value);
            head.commit(&mut disk, &src, p, &mut s, &mut h).unwrap();
            out.fill(0xaa);
            assert_eq!(
                mount(&mut disk, &mut out, &mut s, &mut h).unwrap(),
                (head, src.len())
            );
            assert_eq!(&out[..src.len()], &src);
        }
    }
}
#[test]
fn checksum_lengths() {
    let src = std::array::from_fn::<_, 257, _>(|i| i as u8);
    let mut c = !0u32;
    for (i, &b) in src.iter().enumerate() {
        c ^= b as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ ((c & 1).wrapping_neg() & 0x82f63b78);
        }
        assert_eq!(crc32c(&src[..=i]), !c);
    }
}

fn two_generations() -> Disk {
    let mut disk = Disk(vec![0; 34 * BLOCK], 100);
    let mut head = Head::blank();
    for byte in [1, 2] {
        head.commit(
            &mut disk,
            &[byte; BLOCK],
            Policy::Off,
            &mut [],
            &mut [0; BLOCK],
        )
        .unwrap();
    }
    disk
}

fn read(disk: &mut impl Device) -> Result<(Head, u8)> {
    let mut out = [0; BLOCK];
    let (head, n) = mount(disk, &mut out, &mut [], &mut [0; BLOCK])?;
    assert_eq!(n, BLOCK);
    assert!(out.iter().all(|&b| b == out[0]));
    Ok((head, out[0]))
}

// Stand in for a future writer. A valid header digest distinguishes
// an unknown feature from a torn update.
fn patch_latest(disk: &mut Disk, offset: usize, data: &[u8]) {
    let h = &mut disk.0[BLOCK..2 * BLOCK];
    h[offset..offset + data.len()].copy_from_slice(data);
    let digest = integrity::portable(&h[..128]);
    h[128..160].copy_from_slice(&digest);
}

#[test]
fn wire_digests_and_torn_headers() {
    let mut disk = two_generations();
    let h = &disk.0[BLOCK..2 * BLOCK];
    assert_eq!(&h[..8], b"AGE1\x00\x01\x01\x00");
    assert_eq!(&h[24..56], &integrity::portable(&[2; BLOCK]));
    assert_eq!(&h[128..160], &integrity::portable(&h[..128]));
    assert!(h[56..128].iter().all(|&b| b == 0));
    for i in 0..160 {
        disk.0[BLOCK + i] ^= 1;
        assert_eq!(read(&mut disk).unwrap().1, 1, "byte {i}");
        disk.0[BLOCK + i] ^= 1;
    }
    disk.0[18 * BLOCK + BLOCK - 1] ^= 1;
    disk.0[2 * BLOCK] ^= 1;
    assert_eq!(read(&mut disk), Err(Error::Invalid));
}

#[test]
fn hash_covers_stored_bytes_before_decode() {
    let mut disk = Disk(vec![0; 34 * BLOCK], 100);
    let mut head = Head::blank();
    let mut src = [0; 4 * BLOCK];
    src[..700].fill(42);
    let mut s = [0; 4 * BLOCK];
    let mut h = [0; BLOCK];
    head.commit(&mut disk, &src, Policy::Zle, &mut s, &mut h)
        .unwrap();
    assert_eq!(h[4], 2);
    let k = u32::from_le_bytes(h[20..24].try_into().unwrap()) as usize;
    assert_eq!(
        &h[24..56],
        &integrity::portable(&disk.0[2 * BLOCK..2 * BLOCK + k])
    );
    // Damage literal bytes. The decoder must not get to touch the destination.
    disk.0[2 * BLOCK + 1] ^= 1;
    let mut out = [0x55; 4 * BLOCK];
    assert_eq!(
        mount(&mut disk, &mut out, &mut s, &mut h),
        Err(Error::Invalid)
    );
    assert_eq!(out, [0x55; 4 * BLOCK]);
}

#[test]
fn compatible_hints_survive_writes() {
    let mut disk = two_generations();
    let bits = 1u64 << 63;
    patch_latest(&mut disk, 56, &bits.to_le_bytes());
    let (mut head, byte) = read(&mut disk).unwrap();
    assert_eq!(byte, 2);
    assert!(!head.is_read_only());
    head.commit(
        &mut disk,
        &[3; BLOCK],
        Policy::Off,
        &mut [],
        &mut [0; BLOCK],
    )
    .unwrap();
    assert_eq!(read(&mut disk).unwrap().0.features().compatible, bits);
}

#[test]
fn future_refcounts_and_indexes_are_read_only() {
    for (offset, mask) in [
        (64, Features::RO_SHARED_EXTENTS),
        (64, Features::RO_DEDUP_INDEX),
        (64, 1u64 << 63),
        (80, 99),
    ] {
        let mut disk = two_generations();
        patch_latest(&mut disk, offset, &mask.to_le_bytes());
        for expected in [2, 1] {
            let (mut head, byte) = read(&mut disk).unwrap();
            assert_eq!(byte, expected);
            assert!(head.is_read_only());
            let before = disk.1;
            assert_eq!(
                head.commit(
                    &mut disk,
                    &[3; BLOCK],
                    Policy::Off,
                    &mut [],
                    &mut [0; BLOCK]
                ),
                Err(Error::ReadOnly)
            );
            assert_eq!(disk.1, before);
            disk.0[18 * BLOCK] ^= 1;
        }
    }
}

#[test]
fn required_features_never_downgrade_to_an_older_root() {
    for (offset, value) in [
        (3, b'2'),
        (4, 255),
        (6, 2),
        (7, 1),
        (72, Features::INCOMPAT_JOURNAL as u8),
        (72, Features::INCOMPAT_ZONED_LAYOUT as u8),
        (79, 128),
        (120, 1),
    ] {
        let mut disk = two_generations();
        patch_latest(&mut disk, offset, &[value]);
        assert_eq!(read(&mut disk), Err(Error::Unsupported), "byte {offset}");
    }
    let mut legacy = two_generations();
    let h = &mut legacy.0[BLOCK..2 * BLOCK];
    h[..4].copy_from_slice(b"AGE0");
    h[6..8].fill(0);
    h[24..].fill(0);
    let crc = crc32c(&[2; BLOCK]);
    h[24..28].copy_from_slice(&crc.to_le_bytes());
    let crc = crc32c(&h[..28]);
    h[28..32].copy_from_slice(&crc.to_le_bytes());
    assert_eq!(read(&mut legacy), Err(Error::Unsupported));
}

struct Engine {
    disk: Disk,
    calls: usize,
    result: Result<bool>,
}
impl Device for Engine {
    fn write_model(&self) -> io::WriteModel {
        self.disk.write_model()
    }
    fn read(&mut self, b: u64, dst: &mut [u8]) -> Result<()> {
        self.disk.read(b, dst)
    }
    fn write(&mut self, b: u64, src: &[u8]) -> Result<()> {
        self.disk.write(b, src)
    }
    fn flush(&mut self) -> Result<()> {
        self.disk.flush()
    }
    fn offload_blake3(&mut self, data: &[u8]) -> Result<Option<integrity::Digest>> {
        self.calls += 1;
        Ok(self.result?.then(|| integrity::portable(data)))
    }
}
#[test]
fn offload_interoperability_busy_and_failure() {
    let mut d = Engine {
        disk: two_generations(),
        calls: 0,
        result: Ok(true),
    };
    let (mut head, byte) = read(&mut d).unwrap();
    assert_eq!((byte, d.calls), (2, 1));
    head.commit(&mut d, &[3; BLOCK], Policy::Off, &mut [], &mut [0; BLOCK])
        .unwrap();
    assert_eq!(d.calls, 2);
    assert_eq!(read(&mut d.disk).unwrap().1, 3);
    d.result = Ok(false);
    assert_eq!(read(&mut d).unwrap().1, 3);
    assert_eq!(d.calls, 3);
    d.result = Err(Error::Io);
    let before = d.disk.1;
    assert_eq!(
        head.commit(&mut d, &[4; BLOCK], Policy::Off, &mut [], &mut [0; BLOCK]),
        Err(Error::Io)
    );
    assert_eq!(d.disk.1, before);
    assert_eq!(head.generation(), 3);
    assert_eq!(read(&mut d), Err(Error::Io));
    assert_eq!(read(&mut d.disk).unwrap().1, 3);
    // Holes and the fixed header stay local, even with no working accelerator.
    head.commit(&mut d, &[0; BLOCK], Policy::Zle, &mut [], &mut [0; BLOCK])
        .unwrap();
    assert_eq!(read(&mut d).unwrap().1, 0);
    assert_eq!(d.calls, 5);
}

#[test]
fn fixed_banks_never_overwrite_a_sequential_zone() {
    struct Sequential(Disk);
    impl Device for Sequential {
        fn write_model(&self) -> io::WriteModel {
            io::WriteModel::SequentialRequired
        }
        fn read(&mut self, b: u64, dst: &mut [u8]) -> Result<()> {
            self.0.read(b, dst)
        }
        fn write(&mut self, _: u64, _: &[u8]) -> Result<()> {
            panic!("illegal overwrite")
        }
        fn flush(&mut self) -> Result<()> {
            panic!("unexpected flush")
        }
    }
    let mut d = Sequential(two_generations());
    let (head, byte) = read(&mut d).unwrap();
    assert_eq!(byte, 2);
    assert!(head.is_read_only());
    for mut h in [head, Head::blank()] {
        assert_eq!(
            h.commit(&mut d, &[1; BLOCK], Policy::Off, &mut [], &mut [0; BLOCK]),
            Err(Error::ReadOnly)
        );
    }
}

#[test]
fn bounds_and_legacy_shape_errors() {
    let mut disk = two_generations();
    assert_eq!(disk.submit(&[], &[1]), Err(Error::Invalid));
    let cmd = [io::Run {
        block: 33,
        blocks: 1,
        segments: 1,
    }];
    assert_eq!(disk.submit(&cmd, &[0; BLOCK - 1]), Err(Error::Invalid));
    assert_eq!(disk.submit(&cmd, &[33; BLOCK]), Ok(()));
    assert_eq!(disk.0[33 * BLOCK], 33);
    for n in [0, 1, BLOCK - 1, BLOCK + 1, MAX + BLOCK] {
        assert_eq!(
            encode(&vec![1; n], Policy::Off, &mut []),
            Err(Error::Invalid)
        );
        assert_eq!(
            decode(Codec::Raw, &[], &mut vec![0; n]),
            Err(Error::Invalid)
        );
    }
    assert_eq!(
        encode(&[1; BLOCK], Policy::Zle, &mut []).unwrap().0,
        Codec::Raw
    );
    for (codec, data) in [
        (Codec::Hole, vec![1]),
        (Codec::Raw, vec![]),
        (Codec::Zle, vec![128]),
        (Codec::Zle, vec![0xff; 65]),
        (Codec::Zstd, vec![]),
    ] {
        assert_eq!(
            decode(codec, &data, &mut [0; 2 * BLOCK]),
            Err(Error::Invalid)
        );
    }
    for (offset, bytes) in [
        (5, vec![0]),
        (16, vec![0; 4]),
        (20, vec![0; 4]),
        (4, vec![1]),
        (4, vec![2]),
    ] {
        let mut bad = disk.clone();
        patch_latest(&mut bad, offset, &bytes);
        assert_eq!(read(&mut bad).unwrap().1, 1);
    }
    patch_latest(&mut disk, 4, &[2]);
    patch_latest(&mut disk, 16, &8192u32.to_le_bytes());
    patch_latest(&mut disk, 20, &1u32.to_le_bytes());
    patch_latest(&mut disk, 24, &integrity::portable(&[2]));
    assert_eq!(
        mount(&mut disk, &mut [0; 8192], &mut [0; 4096], &mut [0; BLOCK])
            .unwrap()
            .0
            .generation(),
        1
    );
}
