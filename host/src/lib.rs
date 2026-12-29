//! POSIX image adapter shared by the Debian tools and libfuse3.
mod ffi;
use agefs::{
    checkpoint::Device,
    io::{Limits, WriteModel},
    volume::Volume,
    Error, Policy, Result, BLOCK,
};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
pub type Image = Volume<Backing>;
pub struct Backing {
    file: File,
    blocks: u64,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(i64::MAX as u128) as i64
}
fn io<T>(r: std::io::Result<T>) -> Result<T> {
    r.map_err(|_| Error::Io)
}
fn lock(file: &File, write: bool) -> Result<()> {
    unsafe extern "C" {
        fn flock(fd: i32, op: i32) -> i32;
    }
    // SAFETY: fd stays open. LOCK_NB (4) with LOCK_EX (2) or LOCK_SH (1).
    if unsafe { flock(file.as_raw_fd(), 4 | if write { 2 } else { 1 }) } != 0 {
        return Err(Error::Busy);
    }
    Ok(())
}
impl Backing {
    fn offset(&self, b: u64, len: usize) -> Result<u64> {
        if b >= self.blocks || len as u64 > (self.blocks - b) * BLOCK as u64 {
            return Err(Error::Invalid);
        }
        Ok(b * BLOCK as u64)
    }
}
impl Device for Backing {
    fn write_model(&self) -> WriteModel {
        WriteModel::Random
    }
    fn read(&mut self, b: u64, dst: &mut [u8]) -> Result<()> {
        io(self.file.read_exact_at(dst, self.offset(b, dst.len())?))
    }
    fn write(&mut self, b: u64, data: &[u8]) -> Result<()> {
        io(self.file.write_all_at(data, self.offset(b, data.len())?))
    }
    fn flush(&mut self) -> Result<()> {
        io(self.file.sync_all())
    }
}

pub fn create(path: &Path, mib: u64, policy: Policy) -> Result<Image> {
    if !(1..=1 << 20).contains(&mib) {
        return Err(Error::Invalid);
    }
    let mut uuid = [0; 16];
    io(io(File::open("/dev/urandom"))?.read_exact(&mut uuid))?;
    uuid[6] = uuid[6] & 15 | 64;
    uuid[8] = uuid[8] & 63 | 128;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::Exists
            } else {
                Error::Io
            }
        })?;
    lock(&file, true)?;
    let owner = io(file.metadata())?;
    let blocks = mib * 256;
    io(file.set_len(blocks * BLOCK as u64))?;
    Volume::format(
        Backing { file, blocks },
        blocks,
        uuid,
        policy,
        Limits::WYSE,
        (owner.uid(), owner.gid()),
        now(),
    )
}
pub fn open(path: &Path, write: bool, verify: bool, limits: Limits) -> Result<Image> {
    let file = io(OpenOptions::new().read(true).write(write).open(path))?;
    lock(&file, write)?;
    let m = io(file.metadata())?;
    if !m.is_file() || m.len() % BLOCK as u64 != 0 {
        return Err(Error::Invalid);
    }
    let blocks = m.len() / BLOCK as u64;
    Volume::open(Backing { file, blocks }, blocks, limits, verify)
}
