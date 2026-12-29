//! AGE2 copy-on-write image engine. Needs alloc, no std or platform drivers.
mod allocator;
mod catalog;
mod disk;
mod streams;
mod txn;
use crate::{
    checkpoint::{payload_hash, Device},
    decode, encode,
    integrity::{hash, Digest},
    io::{self, Limits, WriteModel},
    physical, Codec, Error, Policy, Result, BLOCK,
};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    vec,
    vec::Vec,
};
use allocator::Map;
pub use txn::Transaction;
pub const ROOT: u64 = 1;
pub const NAME_MAX: usize = 255;
const MAX_CATALOG: usize = 64 * 1024 * 1024;
const MAX_FILE: u64 = i64::MAX as u64;
const DIRECTORY: u32 = 0o040000;
const REGULAR: u32 = 0o100000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attr {
    pub id: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub links: u32,
    pub allocated: u64,
}
impl Attr {
    pub fn directory(&self) -> bool {
        self.mode & 0o170000 == DIRECTORY
    }
}
#[derive(Clone)]
struct Node {
    owner: Option<u64>,
    attr: Attr,
    names: BTreeMap<Vec<u8>, u64>,
    records: BTreeMap<u64, Record>,
}
impl Node {
    fn new(id: u64, mode: u32, uid: u32, gid: u32, now: i64) -> Self {
        Self {
            owner: None,
            attr: Attr {
                id,
                mode,
                uid,
                gid,
                size: 0,
                mtime: now,
                ctime: now,
                links: if mode & DIRECTORY != 0 { 2 } else { 1 },
                allocated: 0,
            },
            names: BTreeMap::new(),
            records: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pointer {
    block: u64,
    digest: Digest,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    ptr: Pointer,
    stored: u32,
    codec: Codec,
}
impl Record {
    fn blocks(self) -> u64 {
        physical(self.stored as usize) as u64 / BLOCK as u64
    }
}
#[derive(Clone)]
struct State {
    streams: BTreeMap<(u64, Vec<u8>), u64>,
    next: u64,
    nodes: BTreeMap<u64, Arc<Node>>,
}
fn valid_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name != b"."
        && name != b".."
        && !name.contains(&0)
        && !name.contains(&b'/')
}
impl State {
    fn node(&self, id: u64) -> Result<&Node> {
        self.nodes.get(&id).map(Arc::as_ref).ok_or(Error::NotFound)
    }
    fn edit(&mut self, id: u64) -> Result<&mut Node> {
        self.nodes
            .get_mut(&id)
            .map(Arc::make_mut)
            .ok_or(Error::NotFound)
    }
    fn directory(&self, id: u64) -> Result<&BTreeMap<Vec<u8>, u64>> {
        let n = self.node(id)?;
        if !n.attr.directory() {
            return Err(Error::NotDirectory);
        }
        Ok(&n.names)
    }
    fn lookup(&self, path: &[u8]) -> Result<u64> {
        if !path.starts_with(b"/") {
            return Err(Error::Invalid);
        }
        let mut id = ROOT;
        for name in path.split(|&b| b == b'/').filter(|s| !s.is_empty()) {
            if !valid_name(name) {
                return Err(Error::Invalid);
            }
            id = *self.directory(id)?.get(name).ok_or(Error::NotFound)?;
        }
        Ok(id)
    }
}

#[derive(Clone, Copy)]
struct Geometry {
    blocks: u64,
    uuid: [u8; 16],
    policy: Policy,
    compatible: u64,
    ro: u64,
}
impl Geometry {
    fn unit(self) -> usize {
        if self.policy == Policy::Off {
            BLOCK
        } else {
            4 * BLOCK
        }
    }
}

struct Snapshot {
    generation: u64,
    slot: u8,
    state: State,
    geo: Geometry,
    pages: Vec<Pointer>,
    used: Map,
    header: [u8; BLOCK],
}
pub struct Volume<D> {
    dev: D,
    current: Snapshot,
    previous: Option<Map>,
    limits: Limits,
    stopped: bool,
    readonly: bool,
}

fn load_record(dev: &mut impl Device, r: Record, dst: &mut [u8]) -> Result<()> {
    let len = r.stored as usize;
    if r.codec == Codec::Raw {
        dev.read(r.ptr.block, dst)?;
        if payload_hash(dev, dst)? != r.ptr.digest {
            return Err(Error::Corrupt);
        }
    } else {
        let mut buf = vec![0; physical(len)];
        dev.read(r.ptr.block, &mut buf)?;
        let stored = &buf[..len];
        if payload_hash(dev, stored)? != r.ptr.digest {
            return Err(Error::Corrupt);
        }
        decode(r.codec, stored, dst).map_err(|_| Error::Corrupt)?;
    }
    Ok(())
}

impl<D: Device> Volume<D> {
    pub fn into_device(self) -> D {
        self.dev
    }
    pub fn generation(&self) -> u64 {
        self.current.generation
    }
    pub fn uuid(&self) -> [u8; 16] {
        self.current.geo.uuid
    }
    pub fn healthy(&self) -> bool {
        self.previous.is_some()
    }
    pub fn read_only(&self) -> bool {
        self.readonly || self.stopped
    }
    pub fn blocks(&self) -> u64 {
        self.current.geo.blocks
    }
    pub fn free_blocks(&self) -> u64 {
        self.available().free()
    }
    pub fn inode_count(&self) -> usize {
        self.current.state.nodes.len()
    }
    pub fn lookup(&self, path: &[u8]) -> Result<u64> {
        self.current.state.lookup(path)
    }
    pub fn attr(&self, id: u64) -> Result<Attr> {
        Ok(self.current.state.node(id)?.attr)
    }
    pub fn list(&self, id: u64) -> Result<impl Iterator<Item = (&[u8], u64)> + '_> {
        Ok(self
            .current
            .state
            .directory(id)?
            .iter()
            .map(|(n, &id)| (n.as_slice(), id)))
    }
    pub fn read(&mut self, id: u64, offset: u64, out: &mut [u8]) -> Result<usize> {
        let n = self.current.state.node(id)?;
        if n.attr.directory() {
            return Err(Error::IsDirectory);
        }
        let count = (n.attr.size.saturating_sub(offset)).min(out.len() as u64) as usize;
        let unit = self.current.geo.unit();
        let mut buf = Vec::new();
        let mut pos = 0;
        while pos < count {
            let at = offset + pos as u64;
            let index = at / unit as u64;
            let skip = (at % unit as u64) as usize;
            let take = (count - pos).min(unit - skip);
            let dst = &mut out[pos..pos + take];
            if let Some(&rec) = n.records.get(&index) {
                if take == unit {
                    load_record(&mut self.dev, rec, dst)?;
                } else {
                    buf.resize(unit, 0);
                    load_record(&mut self.dev, rec, &mut buf)?;
                    dst.copy_from_slice(&buf[skip..skip + take]);
                }
            } else {
                dst.fill(0)
            }
            pos += take;
        }
        Ok(count)
    }
    fn available(&self) -> Map {
        let mut m = self.current.used.clone();
        if let Some(old) = &self.previous {
            m.union(old)
        }
        m
    }
    pub fn sync(&mut self) -> Result<()> {
        if self.stopped {
            return Err(Error::Io);
        }
        self.dev.flush().inspect_err(|_| self.stopped = true)
    }
}

#[cfg(test)]
#[path = "../../tests/internal/volume.rs"]
mod tests;
