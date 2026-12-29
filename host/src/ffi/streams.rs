//! Linux xattrs are a bounded transport for small alternate data streams.
//! Other xattr namespaces are left to the VFS. Never truncate an oversized ADS.
use super::*;
const PREFIX: &[u8] = b"user.agefs.stream.";
const MAX: u64 = 65536;
const NO_DATA: i32 = -61;
const TOO_BIG: i32 = -7;
const RANGE: i32 = -34;
type Reply = std::result::Result<i32, i32>;

fn output(r: &Request, len: u64, fill: impl FnOnce(&mut [u8]) -> Result<()>) -> Reply {
    if len > MAX {
        return Err(TOO_BIG);
    }
    if r.size != 0 && len != 0 {
        if r.size < len {
            return Err(RANGE);
        }
        // SAFETY: libfuse provided r.size writable bytes.
        fill(unsafe { slice::from_raw_parts_mut(r.buffer, len as usize) }).map_err(errno)?;
    }
    Ok(len as i32)
}
fn list(v: &Image, owner: u64, r: &Request) -> Reply {
    let mut names = Vec::new();
    for (name, _) in v.streams(owner).map_err(errno)? {
        if PREFIX.len() + name.len() > 255 {
            continue;
        }
        names.extend_from_slice(PREFIX);
        names.extend_from_slice(name);
        names.push(0);
        if names.len() > MAX as usize {
            return Err(TOO_BIG);
        }
    }
    output(r, names.len() as u64, |out| {
        out.copy_from_slice(&names);
        Ok(())
    })
}
fn input(r: &Request) -> std::result::Result<&[u8], i32> {
    if r.size > MAX {
        return Err(TOO_BIG);
    }
    let input = if r.size == 0 {
        &[][..]
    } else {
        // SAFETY: setxattr lends the input for the duration of this call.
        unsafe { slice::from_raw_parts(r.buffer, r.size as usize) }
    };
    Ok(input)
}
fn check_flags(flags: u32, id: Option<u64>) -> std::result::Result<(), i32> {
    match (flags, id) {
        (1, Some(_)) => return Err(errno(Error::Exists)),
        (2, None) => return Err(NO_DATA),
        (0..=2, _) => (),
        _ => return Err(errno(Error::Invalid)),
    }
    Ok(())
}
fn set(v: &mut Image, r: &Request, owner: u64, name: &[u8], id: Option<u64>) -> Reply {
    check_flags(r.mode, id)?;
    let input = input(r)?;
    v.transaction(now(), |tx| {
        let id = match id {
            Some(i) => {
                tx.truncate(i, 0)?;
                i
            }
            None => tx.create_stream(owner, name)?,
        };
        tx.write(id, 0, input)
    })
    .map_err(errno)?;
    Ok(0)
}
pub(super) fn call(s: &mut Session, r: &Request, op: i32) -> Reply {
    if s.ro && op >= 17 {
        return Err(errno(Error::ReadOnly));
    }
    let v = &mut s.fs;
    let owner = r.resolve(v).map_err(errno)?;
    if op == 16 {
        return list(v, owner, r);
    }
    let name = r
        .target()
        .strip_prefix(PREFIX)
        .ok_or(errno(Error::Unsupported))?;
    let id = v.stream(owner, name).ok();
    if op == 17 {
        return set(v, r, owner, name, id);
    }
    existing(v, r, op, owner, name, id.ok_or(NO_DATA)?)
}
fn existing(v: &mut Image, r: &Request, op: i32, owner: u64, name: &[u8], data: u64) -> Reply {
    if op == 18 {
        v.transaction(now(), |tx| tx.remove_stream(owner, name))
            .map_err(errno)?;
        return Ok(0);
    }
    let size = v.attr(data).map_err(errno)?.size;
    output(r, size, |out| v.read(data, 0, out).map(|_| ()))
}
