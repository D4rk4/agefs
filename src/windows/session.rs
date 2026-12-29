//! An exclusive handle table for a mounted volume. The caller must enforce
//! permissions and expand generic rights before passing granted access here.
use super::{Open, DELETE};
use crate::{
    checkpoint::Device,
    volume::{Volume, ROOT},
    Error,
};
use alloc::{collections::BTreeMap, string::String, vec::Vec};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    Fs(Error),
    AccessDenied,
    SharingViolation,
    DeletePending,
    BadHandle,
    Ambiguous,
}
impl From<Error> for Fault {
    fn from(e: Error) -> Self {
        Self::Fs(e)
    }
}
type Result<T> = core::result::Result<T, Fault>;

/// New and OpenOrCreate can create an ADS on an existing owner.
/// Base file creation is still a namespace operation on the volume.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Disposition {
    New,
    Existing,
    OpenOrCreate,
    Overwrite,
}

#[derive(Clone)]
struct Target {
    owner: u64,
    path: Vec<u8>,
    name: Vec<u8>,
}
struct Handle {
    target: Target,
    data: u64,
    rights: u32,
    open: Open,
}
type Table = [u16; 65536];
pub struct Session<'a, D> {
    fs: Volume<D>,
    table: &'a Table,
    next: u64,
    handles: BTreeMap<u64, Handle>,
    pending: BTreeMap<u64, Target>,
}

fn parts(leaf: &str) -> Result<(&str, &str)> {
    let mut fields = leaf.split(':');
    let base = fields.next().unwrap();
    let stream = fields.next();
    match fields.next() {
        Some(t) if t.eq_ignore_ascii_case("$DATA") && fields.next().is_none() => (),
        None if stream != Some("") => (),
        _ => return Err(Error::Unsupported.into()),
    }
    if base.is_empty() {
        return Err(Error::Invalid.into());
    }
    Ok((base, stream.unwrap_or("")))
}
fn find<'a>(
    items: impl Iterator<Item = (&'a [u8], u64)>,
    name: &str,
    table: &Table,
) -> Result<Option<(&'a [u8], u64)>> {
    let fold = |u: u16| table[u as usize];
    let key: Vec<_> = name.encode_utf16().map(fold).collect();
    let mut matches = items.filter(|(raw, _)| {
        core::str::from_utf8(raw).is_ok_and(|s| s.encode_utf16().map(fold).eq(key.iter().copied()))
    });
    let found = matches.next();
    if matches.next().is_some() {
        return Err(Fault::Ambiguous);
    }
    Ok(found)
}
fn allows_across_streams(a: Open, b: Open) -> bool {
    a.access == 0 || b.access == 0 || ((a.access & !b.share | b.access & !a.share) & DELETE) == 0
}
impl<'a, D: Device> Session<'a, D> {
    pub fn new(fs: Volume<D>, table: &'a Table) -> Self {
        Self {
            fs,
            table,
            next: 1,
            handles: BTreeMap::new(),
            pending: BTreeMap::new(),
        }
    }
    pub fn volume(&self) -> &Volume<D> {
        &self.fs
    }
    pub fn into_volume(self) -> Volume<D> {
        self.fs
    }
    fn resolve(&self, path: &[u16]) -> Result<(Target, Option<u64>)> {
        let text = String::from_utf16(path).map_err(|_| Error::Invalid)?;
        let text = text.strip_prefix('\\').ok_or(Error::Invalid)?;
        let mut components = text.rsplitn(2, '\\');
        let (base, name) = parts(components.next().unwrap())?;
        let (owner, path) = self.resolve_owner(components.next(), base)?;
        let (name, id) = self.data(owner, name)?;
        Ok((Target { owner, path, name }, id))
    }
    fn resolve_owner(&self, parent: Option<&str>, base: &str) -> Result<(u64, Vec<u8>)> {
        let mut owner = ROOT;
        let mut path = Vec::new();
        let dirs = parent.into_iter().flat_map(|s| s.split('\\'));
        for component in dirs.chain(core::iter::once(base)) {
            if component.contains(':') {
                return Err(Error::Invalid.into());
            }
            let (raw, id) =
                find(self.fs.list(owner)?, component, self.table)?.ok_or(Error::NotFound)?;
            path.push(b'/');
            path.extend_from_slice(raw);
            owner = id;
        }
        Ok((owner, path))
    }
    fn data(&self, owner: u64, name: &str) -> Result<(Vec<u8>, Option<u64>)> {
        if name.is_empty() {
            if self.fs.attr(owner)?.directory() {
                return Err(Error::IsDirectory.into());
            }
            return Ok((Vec::new(), Some(owner)));
        }
        match find(self.fs.streams(owner)?, name, self.table)? {
            Some((raw, id)) => Ok((raw.to_vec(), Some(id))),
            None => Ok((name.as_bytes().to_vec(), None)),
        }
    }
    fn check(&self, owner: u64, data: Option<u64>, open: Open) -> Result<()> {
        if self.pending.contains_key(&owner)
            || data.is_some_and(|id| self.pending.contains_key(&id))
        {
            return Err(Fault::DeletePending);
        }
        for h in self.handles.values().filter(|h| h.target.owner == owner) {
            let ok = if Some(h.data) == data {
                open.compatible(h.open)
            } else {
                allows_across_streams(open, h.open)
            };
            if !ok {
                return Err(Fault::SharingViolation);
            }
        }
        Ok(())
    }
    fn prepare(
        &mut self,
        t: &Target,
        data: Option<u64>,
        how: Disposition,
        rights: u32,
        now: i64,
    ) -> Result<u64> {
        use Disposition::*;
        match (data, how) {
            (None, New | OpenOrCreate) => Ok(self
                .fs
                .transaction(now, |tx| tx.create_stream(t.owner, &t.name))?),
            (None, _) => Err(Error::NotFound.into()),
            (Some(_), Overwrite) if rights & 2 == 0 => Err(Fault::AccessDenied),
            (Some(id), Overwrite) => {
                self.fs.transaction(now, |tx| tx.truncate(id, 0))?;
                Ok(id)
            }
            (Some(id), _) => Ok(id),
        }
    }
    pub fn open(
        &mut self,
        path: &[u16],
        rights: u32,
        share: u8,
        how: Disposition,
        now: i64,
    ) -> Result<u64> {
        let (target, data) = self.resolve(path)?;
        if data.is_some() && how == Disposition::New {
            return Err(Error::Exists.into());
        }
        let open = Open::from_nt(rights, share);
        self.check(target.owner, data, open)?;
        let key = self.next;
        let next = key.checked_add(1).ok_or(Error::Exhausted)?;
        let data = self.prepare(&target, data, how, rights, now)?;
        self.handles.insert(
            key,
            Handle {
                target,
                data,
                rights,
                open,
            },
        );
        self.next = next;
        Ok(key)
    }
    fn handle(&self, key: u64) -> Result<&Handle> {
        self.handles.get(&key).ok_or(Fault::BadHandle)
    }
    pub fn file_id(&self, key: u64) -> Result<u64> {
        Ok(self.handle(key)?.target.owner)
    }
    pub fn read(&mut self, key: u64, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let h = self.handle(key)?;
        if h.rights & 1 == 0 {
            return Err(Fault::AccessDenied);
        }
        Ok(self.fs.read(h.data, offset, buf)?)
    }
    pub fn write(&mut self, key: u64, offset: u64, buf: &[u8], now: i64) -> Result<()> {
        let h = self.handle(key)?;
        let id = h.data;
        let at = match h.rights & 6 {
            0 => return Err(Fault::AccessDenied),
            4 => self.fs.attr(id)?.size,
            _ => offset,
        };
        Ok(self.fs.transaction(now, |tx| tx.write(id, at, buf))?)
    }
    pub fn delete_on_close(&mut self, key: u64) -> Result<()> {
        let h = self.handles.get(&key).ok_or(Fault::BadHandle)?;
        if h.open.access & DELETE == 0 {
            return Err(Fault::AccessDenied);
        }
        self.pending
            .entry(h.data)
            .or_insert_with(|| h.target.clone());
        Ok(())
    }
    fn last(&self, id: u64, closing: u64) -> bool {
        self.pending.contains_key(&id)
            && !self
                .handles
                .iter()
                .any(|(&key, h)| key != closing && (h.data == id || h.target.owner == id))
    }
    pub fn close(&mut self, key: u64, now: i64) -> Result<()> {
        let h = self.handle(key)?;
        let (owner, data) = (h.target.owner, h.data);
        let all = self.last(owner, key);
        let stream = data != owner && self.last(data, key);
        if all || stream {
            self.unlink(owner, data, stream, all, now)?;
            if stream {
                self.pending.remove(&data);
            }
            if all {
                self.pending.remove(&owner);
            }
        }
        self.handles.remove(&key);
        Ok(())
    }
    fn unlink(&mut self, owner: u64, data: u64, stream: bool, all: bool, now: i64) -> Result<()> {
        let pending = &self.pending;
        self.fs.transaction(now, |tx| {
            if stream {
                tx.remove_stream(owner, &pending[&data].name)?;
            }
            if all {
                tx.remove(&pending[&owner].path, false)?;
            }
            Ok(())
        })?;
        Ok(())
    }
}
