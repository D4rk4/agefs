use super::*;
use std::ffi::CString;
use std::os::unix::fs::FileExt;
use std::ptr::{null, null_mut};
unsafe extern "C" fn collect(ctx: *mut c_void, p: *const c_char, cookie: u64) -> i32 {
    let rows = &mut *ctx.cast::<Vec<(Vec<u8>, u64)>>();
    rows.push((bytes(p).to_vec(), cookie));
    i32::from(rows.len() == 2)
}
#[test]
fn callbacks_persist_and_enforce_access() {
    let path = std::env::temp_dir().join(format!("agefs-ffi-{}", std::process::id()));
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    let mut session = null_mut();
    let mut r = Request {
        path: c"/dir".as_ptr(),
        second: null(),
        buffer: null_mut(),
        id: 0,
        offset: 0,
        size: 0,
        blocks: 0,
        mtime: 0,
        ctime: 0,
        mode: 0o755,
        uid: 20,
        gid: 30,
        links: 0,
    };
    let mut image = crate::create(&path, 1, agefs::Policy::Off).unwrap();
    assert_eq!(image.sync(), Ok(()));
    unsafe {
        assert_eq!(age_open(name.as_ptr(), 0, 1, &mut session), -16);
        drop(image);
        assert_eq!(age_open(name.as_ptr(), 0, 4, &mut session), -22);
        assert_eq!(age_open(name.as_ptr(), 0, 1, &mut session), 0);
        let call = |op, r: &mut Request| age_call(session, op, r);
        assert_eq!(call(1, &mut r), 0);
        assert_eq!(r.blocks, 256);
        assert!(r.size < 256);
        assert_eq!(call(6, &mut r), 0);
        r.path = c"/dir/x".as_ptr();
        assert_eq!(call(5, &mut r), 0);
        let inode = r.id;
        r.offset = 4001;
        r.size = 0;
        assert_eq!(call(4, &mut r), 0);
        r.size = u64::MAX;
        assert_eq!(call(4, &mut r), -27);
        let mut data = [9; 8100];
        r.size = data.len() as u64;
        r.buffer = data.as_mut_ptr();
        assert_eq!(call(4, &mut r), 8100);
        r.id = 0;
        r.second = c"/dir/y".as_ptr();
        assert_eq!(call(10, &mut r), 0);
        assert_eq!(call(10, &mut r), -17);
        r.second = c"/dir/z".as_ptr();
        r.mode = 0;
        assert_eq!(call(9, &mut r), 0);
        r.id = inode;
        r.path = null();
        r.size = 8100;
        assert_eq!(call(11, &mut r), 0);
        r.mode = 0o640;
        r.uid = 100;
        r.gid = 200;
        r.mtime = 88;
        for op in [12, 13, 14, 0, 2] {
            assert_eq!(call(op, &mut r), 0);
        }
        assert_eq!(
            (r.links, r.mode, r.uid, r.gid, r.mtime),
            (2, 0o100640, 100, 200, 88)
        );
        assert_eq!(call(90, &mut r), -95);
        let mut x = Request {
            second: c"user.agefs.stream.x".as_ptr(),
            size: 3,
            mode: 0,
            ..r
        };
        assert_eq!(call(15, &mut x), -61);
        assert_eq!(call(18, &mut x), -61);
        x.mode = 2;
        assert_eq!(call(17, &mut x), -61);
        x.mode = 1;
        assert_eq!(call(17, &mut x), 0);
        assert_eq!(call(17, &mut x), -17);
        x.size = 0;
        assert_eq!(call(15, &mut x), 3);
        assert_eq!(call(16, &mut x), 20);
        x.size = 1;
        assert_eq!(call(15, &mut x), -34);
        assert_eq!(call(16, &mut x), -34);
        x.size = 64;
        assert_eq!(call(16, &mut x), 20);
        assert_eq!(&data[..20], b"user.agefs.stream.x\0");
        assert_eq!(call(15, &mut x), 3);
        assert_eq!(&data[..3], &[9; 3]);
        x.size = 0;
        x.mode = 2;
        assert_eq!(call(17, &mut x), 0);
        assert_eq!(call(15, &mut x), 0);
        assert_eq!(call(18, &mut x), 0);
        x.mode = 3;
        assert_eq!(call(17, &mut x), -22);
        x.mode = 0;
        x.size = 65537;
        assert_eq!(call(17, &mut x), -7);
        x.second = c"user.other".as_ptr();
        assert_eq!(call(17, &mut x), -95);
        let mut names: Vec<(Vec<u8>, u64)> = vec![];
        let p = (&mut names as *mut Vec<_>).cast();
        assert_eq!(age_list(session, c"/dir".as_ptr(), 0, p, collect), 0);
        assert_eq!(age_list(session, c"/dir".as_ptr(), 2, p, collect), 0);
        assert_eq!(
            names,
            vec![
                (b".".to_vec(), 1),
                (b"..".to_vec(), 2),
                (b"y".to_vec(), 3),
                (b"z".to_vec(), 4)
            ]
        );
        assert_eq!(age_list(session, c"/dir/z".as_ptr(), 0, p, collect), -20);
        age_close(session);
        assert_eq!(age_open(name.as_ptr(), 1, 2, &mut session), 0);
        data.fill(0);
        assert_eq!(age_call(session, 3, &mut r), 4099);
        assert!(data[..4099].iter().all(|&b| b == 9));
        assert_eq!(age_call(session, 4, &mut r), -30);
        assert_eq!(age_call(session, 2, &mut r), 0);
        age_close(session);
        assert_eq!(age_open(name.as_ptr(), 0, 0, &mut session), 0);
        r.path = c"/dir".as_ptr();
        r.id = 0;
        assert_eq!(age_call(session, 8, &mut r), -39);
        assert_eq!(age_call(session, 7, &mut r), -21);
        for f in [c"/dir/y", c"/dir/z"] {
            r.path = f.as_ptr();
            assert_eq!(age_call(session, 7, &mut r), 0);
            assert_eq!(age_call(session, 0, &mut r), -2);
        }
        r.path = c"/dir".as_ptr();
        assert_eq!(age_call(session, 8, &mut r), 0);
        assert_eq!(age_call(session, 0, &mut r), -2);
        r.path = null();
        assert_eq!(age_call(session, 0, &mut r), -22);
        age_close(session);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    for off in [0, 4096] {
        let mut h = [0; 4096];
        file.read_exact_at(&mut h, off).unwrap();
        h[64] = 1;
        let d = agefs::integrity::hash(&h[..4064]);
        h[4064..].copy_from_slice(&d);
        file.write_all_at(&h, off).unwrap();
    }
    assert!(matches!(start(&path, false, 0), Err(Error::ReadOnly)));
    assert!(start(&path, true, 1).is_ok());
    file.set_len(11).unwrap();
    assert!(matches!(start(&path, true, 1), Err(Error::Invalid)));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn xattr_limits_and_image_boundaries() {
    use agefs::checkpoint::Device;
    let path = std::env::temp_dir().join(format!("agefs-xattrs-{}", std::process::id()));
    let mut fs = crate::create(&path, 2, agefs::Policy::Off).unwrap();
    let owner = fs
        .transaction(1, |t| {
            let id = t.create(b"/item", false, 0o600, 0, 0)?;
            t.create_stream(id, &[b'x'; 255])?;
            let ads = t.create_stream(id, b"big")?;
            t.write(ads, 65536, b"x")?;
            Ok(id)
        })
        .unwrap();
    let mut s = Session { fs, ro: true };
    let mut r = Request {
        path: null(),
        second: c"user.agefs.stream.big".as_ptr(),
        id: owner,
        buffer: null_mut(),
        size: 0,
        offset: 0,
        mode: 0,
        uid: 0,
        gid: 0,
        links: 0,
        mtime: 0,
        ctime: 0,
        blocks: 0,
    };
    unsafe {
        assert_eq!(age_call(&mut s, 17, &mut r), -30);
        assert_eq!(age_call(&mut s, 15, &mut r), -7);
        assert_eq!(age_call(&mut s, 16, &mut r), 22);
    }
    s.fs.transaction(2, |t| {
        for n in 0..300 {
            t.create_stream(owner, format!("{n:0230}").as_bytes())?;
        }
        Ok(())
    })
    .unwrap();
    unsafe {
        assert_eq!(age_call(&mut s, 16, &mut r), -7);
    }
    let mut d = s.fs.into_device();
    assert_eq!(d.read(512, &mut [0; 1]), Err(Error::Invalid));
    assert_eq!(d.write(511, &[1; 4097]), Err(Error::Invalid));
    assert_eq!(errno(Error::Exhausted), -28);
    for e in [Error::Io, Error::Corrupt, Error::Scratch] {
        assert_eq!(errno(e), -5);
    }
    drop(d);
    std::fs::remove_file(path).unwrap();
}
