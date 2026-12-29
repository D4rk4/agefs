//! Private Linux ABI shared with fuse.c. Calls are serialized by libfuse -s.
//! All pointers, lengths and NUL-terminated strings are borrowed for one call.
mod streams;
use super::{now, Image};
use agefs::{io::Limits, volume::Attr, Error, Result};
use std::{
    ffi::{c_char, c_void, CStr, OsStr},
    os::unix::ffi::OsStrExt,
    path::Path,
    slice,
};

#[repr(C)]
struct Request {
    path: *const c_char,
    second: *const c_char,
    buffer: *mut u8,
    id: u64,
    offset: u64,
    size: u64,
    blocks: u64,
    mtime: i64,
    ctime: i64,
    mode: u32,
    uid: u32,
    gid: u32,
    links: u32,
}
struct Session {
    fs: Image,
    ro: bool,
}
fn errno(error: Error) -> i32 {
    // Linux errno, independent of the build host.
    match error {
        Error::ReadOnly => -30,
        Error::Exhausted => -28,
        Error::TooLarge => -27,
        Error::Busy => -16,
        Error::Unsupported => -95,
        Error::Invalid => -22,

        other => path_error(other),
    }
}
fn path_error(e: Error) -> i32 {
    match e {
        Error::NotFound => -2,
        Error::Exists => -17,
        Error::NotDirectory => -20,
        Error::IsDirectory => -21,
        Error::NotEmpty => -39,
        _ => -5,
    }
}
unsafe fn bytes<'a>(ptr: *const c_char) -> &'a [u8] {
    if ptr.is_null() {
        return &[];
    }
    CStr::from_ptr(ptr).to_bytes()
}
impl Request {
    fn path(&self) -> &[u8] {
        unsafe { bytes(self.path) }
    }
    fn target(&self) -> &[u8] {
        unsafe { bytes(self.second) }
    }
    fn resolve(&self, v: &Image) -> Result<u64> {
        if self.id == 0 {
            v.lookup(self.path())
        } else {
            Ok(self.id)
        }
    }
    fn fill(&mut self, a: Attr) {
        self.id = a.id;
        self.mode = a.mode;
        self.size = a.size;
        self.blocks = a.allocated;
        self.uid = a.uid;
        self.gid = a.gid;
        self.links = a.links;
        self.mtime = a.mtime;
        self.ctime = a.ctime;
    }
}
fn start(path: &Path, ro: bool, profile: i32) -> Result<Session> {
    let limits = match profile {
        0 => Limits::WYSE,
        1 => Limits::HIGH_IOPS,
        2 => Limits::SMR,
        _ => return Err(Error::Invalid),
    };
    let fs = super::open(path, !ro, false, limits)?;
    if !ro && fs.read_only() {
        return Err(Error::ReadOnly);
    }
    Ok(Session { fs, ro })
}
#[cfg_attr(not(test), no_mangle)]
unsafe extern "C" fn age_open(
    path: *const c_char,
    ro: i32,
    profile: i32,
    handle: *mut *mut Session,
) -> i32 {
    match start(Path::new(OsStr::from_bytes(bytes(path))), ro != 0, profile) {
        Ok(session) => {
            *handle = Box::into_raw(Box::new(session));
            0
        }
        Err(e) => errno(e),
    }
}
#[cfg_attr(not(test), no_mangle)]
unsafe extern "C" fn age_close(handle: *mut Session) {
    drop(Box::from_raw(handle))
}

fn transfer(v: &mut Image, r: &Request, write: bool) -> Result<i32> {
    if r.size > i32::MAX as u64 {
        return Err(Error::TooLarge);
    }
    let id = r.resolve(v)?;
    if r.size == 0 {
        return Ok(0);
    }
    let len = r.size as usize;
    if write {
        // SAFETY: libfuse supplies a readable buffer for a write callback.
        let data = unsafe { slice::from_raw_parts(r.buffer, len) };
        v.transaction(now(), |t| t.write(id, r.offset, data))?;
        Ok(len as i32)
    } else {
        // SAFETY: the read callback owns the entire output buffer.
        let out = unsafe { slice::from_raw_parts_mut(r.buffer, len) };
        Ok(v.read(id, r.offset, out)? as i32)
    }
}
fn namespace(v: &mut Image, r: &mut Request, op: i32) -> Result<()> {
    v.transaction(now(), |t| match op {
        5 | 6 => {
            r.id = t.create(r.path(), op == 6, r.mode, r.uid, r.gid)?;
            Ok(())
        }
        7 | 8 => t.remove(r.path(), op == 8),
        9 => t.rename(r.path(), r.target(), r.mode != 0),
        _ => t.link(t.lookup(r.path())?, r.target()),
    })
}
fn change(v: &mut Image, r: &Request, op: i32) -> Result<()> {
    let id = r.resolve(v)?;
    v.transaction(now(), |t| match op {
        11 => t.truncate(id, r.size),
        12 => t.setattr(id, Some(r.mode), None, None, None),
        13 => t.setattr(
            id,
            None,
            (r.uid != u32::MAX).then_some(r.uid),
            (r.gid != u32::MAX).then_some(r.gid),
            None,
        ),
        14 => t.setattr(id, None, None, None, Some(r.mtime)),
        _ => Err(Error::Unsupported),
    })
}
fn query(s: &mut Session, r: &mut Request, op: i32) -> Result<i32> {
    let v = &mut s.fs;
    match op {
        0 => r.fill(v.attr(r.resolve(v)?)?),
        1 => {
            r.blocks = v.blocks();
            r.size = v.free_blocks();
        }
        2 => {
            if !s.ro {
                v.sync()?
            }
        }
        _ => return transfer(v, r, false),
    }
    Ok(0)
}
fn dispatch(s: &mut Session, r: &mut Request, op: i32) -> Result<i32> {
    let v = &mut s.fs;
    match op {
        0..=3 => return query(s, r, op),
        _ if s.ro => return Err(Error::ReadOnly),
        4 => return transfer(v, r, true),
        5..=10 => namespace(v, r, op)?,
        _ => change(v, r, op)?,
    }
    Ok(0)
}
#[cfg_attr(not(test), no_mangle)]
unsafe extern "C" fn age_call(s: *mut Session, op: i32, r: *mut Request) -> i32 {
    if (15..=18).contains(&op) {
        return streams::call(&mut *s, &*r, op).unwrap_or_else(|e| e);
    }
    dispatch(&mut *s, &mut *r, op).unwrap_or_else(errno)
}
type Emit = unsafe extern "C" fn(*mut c_void, *const c_char, u64) -> i32;
#[cfg_attr(not(test), no_mangle)]
unsafe extern "C" fn age_list(
    s: *const Session,
    path: *const c_char,
    offset: u64,
    ctx: *mut c_void,
    emit: Emit,
) -> i32 {
    let v = &(*s).fs;
    let entries = match v.lookup(bytes(path)).and_then(|id| v.list(id)) {
        Ok(it) => it,
        Err(e) => return errno(e),
    };
    let names = [b".".as_slice(), b".."]
        .into_iter()
        .chain(entries.map(|(n, _)| n));
    for (i, n) in names.enumerate().skip(offset as usize) {
        let mut buf = [0u8; 256];
        buf[..n.len()].copy_from_slice(n);
        if emit(ctx, buf.as_ptr().cast(), i as u64 + 1) != 0 {
            break;
        }
    }
    0
}
#[cfg(test)]
#[path = "../tests/cases/fuse_api.rs"]
mod tests;
