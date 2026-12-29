use agefs::{checkpoint::*, windows::*, *};
#[derive(Clone)]
struct Disk(Vec<u8>, usize);
impl Device for Disk {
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
