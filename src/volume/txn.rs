use super::*;

pub struct Transaction<'a, D> {
    dev: &'a mut D,
    pub(super) state: State,
    pub(super) dirty: BTreeMap<(u64, u64), Vec<u8>>,
    pub(super) now: i64,
    unit: usize,
}

impl<D: Device> Volume<D> {
    fn publish_checked(
        &mut self,
        state: State,
        dirty: BTreeMap<(u64, u64), Vec<u8>>,
    ) -> Result<()> {
        let result = self.publish(state, dirty);
        if result == Err(Error::Io) {
            self.stopped = true;
        }
        result
    }
    /// A successful call has completed BOTH durability barriers. Drop this
    /// handle and remount after a failure during publication.
    pub fn transaction<T>(
        &mut self,
        now: i64,
        edit: impl FnOnce(&mut Transaction<'_, D>) -> Result<T>,
    ) -> Result<T> {
        self.allow_change()?;
        let mut tx = Transaction {
            dev: &mut self.dev,
            state: self.current.state.clone(),
            dirty: BTreeMap::new(),
            now,
            unit: self.current.geo.unit(),
        };
        let result = edit(&mut tx)?;
        let Transaction { state, dirty, .. } = tx;
        self.publish_checked(state, dirty)?;
        Ok(result)
    }
}
impl<D: Device> Transaction<'_, D> {
    pub fn lookup(&self, path: &[u8]) -> Result<u64> {
        self.state.lookup(path)
    }
    fn parent<'b>(&self, path: &'b [u8]) -> Result<(u64, &'b [u8])> {
        let i = path
            .iter()
            .rposition(|&b| b == b'/')
            .ok_or(Error::Invalid)?;
        let name = &path[i + 1..];
        if !valid_name(name) {
            return Err(Error::Invalid);
        }
        let id = self.lookup(&path[..i.max(1)])?;
        self.state.directory(id)?;
        Ok((id, name))
    }
    fn attach(&mut self, dir: u64, name: &[u8], id: u64) -> Result<()> {
        let isdir = self.state.node(id)?.attr.directory();
        let d = self.state.edit(dir)?;
        d.names.insert(name.to_vec(), id);
        d.attr.mtime = self.now;
        d.attr.ctime = self.now;
        d.attr.links += u32::from(isdir);
        Ok(())
    }
    fn detach(&mut self, dir: u64, name: &[u8], isdir: bool) -> Result<()> {
        let d = self.state.edit(dir)?;
        d.names.remove(name).ok_or(Error::NotFound)?;
        d.attr.links -= u32::from(isdir);
        d.attr.ctime = self.now;
        d.attr.mtime = self.now;
        Ok(())
    }
    pub fn create(
        &mut self,
        path: &[u8],
        directory: bool,
        mode: u32,
        uid: u32,
        gid: u32,
    ) -> Result<u64> {
        let (p, name) = self.parent(path)?;
        if self.state.directory(p)?.contains_key(name) {
            return Err(Error::Exists);
        }
        let kind = if directory { DIRECTORY } else { REGULAR };
        let id = self.allocate(kind | (mode & 0o7777), uid, gid)?;
        self.attach(p, name, id)?;
        Ok(id)
    }
    pub(super) fn allocate(&mut self, mode: u32, uid: u32, gid: u32) -> Result<u64> {
        let id = self.state.next;
        self.state.next = id.checked_add(1).ok_or(Error::Exhausted)?;
        self.state
            .nodes
            .insert(id, Arc::new(Node::new(id, mode, uid, gid, self.now)));
        Ok(id)
    }
    pub fn link(&mut self, id: u64, path: &[u8]) -> Result<()> {
        let (p, name) = self.parent(path)?;
        if self.state.directory(p)?.contains_key(name) {
            return Err(Error::Exists);
        }
        if self.state.hidden(id) {
            return Err(Error::Invalid);
        }
        let n = self.state.edit(id)?;
        if n.attr.directory() {
            return Err(Error::IsDirectory);
        }
        n.attr.links = n.attr.links.checked_add(1).ok_or(Error::Exhausted)?;
        n.attr.ctime = self.now;
        self.attach(p, name, id)
    }
    pub fn remove(&mut self, path: &[u8], directory: bool) -> Result<()> {
        let (p, name) = self.parent(path)?;
        let id = *self.state.directory(p)?.get(name).ok_or(Error::NotFound)?;
        if self.removable(id, directory)? {
            self.discard_file(id);
        } else {
            let n = self.state.edit(id)?;
            n.attr.links -= 1;
            n.attr.ctime = self.now;
        }
        self.detach(p, name, directory)
    }
    fn removable(&self, id: u64, directory: bool) -> Result<bool> {
        let n = self.state.node(id)?;
        if n.attr.directory() != directory {
            return Err(if directory {
                Error::NotDirectory
            } else {
                Error::IsDirectory
            });
        }
        if !n.names.is_empty() {
            return Err(Error::NotEmpty);
        }
        Ok(directory || n.attr.links == 1)
    }
    fn check_move(&self, id: u64, q: u64, dir: bool) -> Result<()> {
        if dir {
            let mut queue = vec![id];
            while let Some(d) = queue.pop() {
                if d == q {
                    return Err(Error::Invalid);
                }
                let node = self.state.node(d)?;
                queue.extend(node.names.values().copied());
            }
        }
        Ok(())
    }
    fn replace(
        &mut self,
        id: u64,
        dst: &[u8],
        target: Option<u64>,
        no_replace: bool,
        dir: bool,
    ) -> Result<bool> {
        if let Some(target) = target {
            if no_replace {
                return Err(Error::Exists);
            }
            if target == id {
                return Ok(false);
            }
            self.remove(dst, dir)?;
        }
        Ok(true)
    }
    fn origin(&self, parent: u64, name: &[u8]) -> Result<(u64, bool)> {
        let id = *self
            .state
            .directory(parent)?
            .get(name)
            .ok_or(Error::NotFound)?;
        Ok((id, self.state.node(id)?.attr.directory()))
    }
    fn destination(&self, id: u64, dir: bool, q: u64, b: &[u8]) -> Result<Option<u64>> {
        self.check_move(id, q, dir)?;
        Ok(self.state.directory(q)?.get(b).copied())
    }
    pub fn rename(&mut self, src: &[u8], dst: &[u8], no_replace: bool) -> Result<()> {
        let (p, a) = self.parent(src)?;
        let (q, b) = self.parent(dst)?;
        let (id, dir) = self.origin(p, a)?;
        let target = self.destination(id, dir, q, b)?;
        if !self.replace(id, dst, target, no_replace, dir)? {
            return Ok(());
        }
        self.detach(p, a, dir)?;
        self.state.edit(id)?.attr.ctime = self.now;
        self.attach(q, b, id)
    }
    pub fn setattr(
        &mut self,
        id: u64,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
        mtime: Option<i64>,
    ) -> Result<()> {
        let a = &mut self.state.edit(id)?.attr;
        if let Some(m) = mode {
            a.mode = (a.mode & 0o170000) | (m & 0o7777);
        }
        if let Some(u) = uid {
            a.uid = u;
        }
        if let Some(g) = gid {
            a.gid = g;
        }
        if uid.is_some() || gid.is_some() {
            a.mode &= !0o6000;
        }
        if let Some(t) = mtime {
            a.mtime = t;
        }
        a.ctime = self.now;
        Ok(())
    }
    fn buffer(&mut self, id: u64, index: u64, whole: bool) -> Result<&mut [u8]> {
        let key = (id, index);
        if let alloc::collections::btree_map::Entry::Vacant(slot) = self.dirty.entry(key) {
            let mut buf = vec![0; self.unit];
            if !whole {
                if let Some(&r) = self.state.node(id)?.records.get(&index) {
                    load_record(self.dev, r, &mut buf)?;
                }
            }
            slot.insert(buf);
        }
        Ok(self.dirty.get_mut(&key).unwrap())
    }
    pub(super) fn touch(&mut self, id: u64) -> Result<()> {
        let a = &mut self.state.edit(id)?.attr;

        a.ctime = self.now;
        a.mtime = self.now;
        a.mode &= !0o6000;
        Ok(())
    }
    fn resize(&mut self, id: u64, size: u64) -> Result<()> {
        let n = self.state.edit(id)?;
        n.attr.size = size;
        if let Some(owner) = n.owner {
            self.touch(owner)?;
        }
        self.touch(id)
    }
    pub fn write(&mut self, id: u64, offset: u64, src: &[u8]) -> Result<()> {
        let a = self.state.node(id)?.attr;
        if a.directory() {
            return Err(Error::IsDirectory);
        }
        let end = offset
            .checked_add(src.len() as u64)
            .filter(|&x| x <= MAX_FILE)
            .ok_or(Error::TooLarge)?;
        if src.is_empty() {
            return Ok(());
        }
        let mut pos = 0;
        let unit = self.unit;
        while pos < src.len() {
            let at = offset + pos as u64;
            let skip = (at % unit as u64) as usize;
            let take = (unit - skip).min(src.len() - pos);
            self.buffer(id, at / unit as u64, take == unit)?[skip..skip + take]
                .copy_from_slice(&src[pos..pos + take]);
            pos += take;
        }
        self.resize(id, end.max(a.size))
    }
    pub fn truncate(&mut self, id: u64, size: u64) -> Result<()> {
        if size > MAX_FILE {
            return Err(Error::TooLarge);
        }
        let n = self.state.node(id)?;
        if n.attr.directory() {
            return Err(Error::IsDirectory);
        }
        if size < n.attr.size {
            self.shrink(id, size)?;
        }
        self.resize(id, size)
    }
    fn shrink(&mut self, id: u64, size: u64) -> Result<()> {
        let n = self.state.node(id)?;
        let unit = self.unit as u64;
        let stop = size.div_ceil(unit);
        let last = size / unit;
        if size % unit != 0
            && (n.records.contains_key(&last) || self.dirty.contains_key(&(id, last)))
        {
            self.buffer(id, last, false)?[(size % unit) as usize..].fill(0);
        }
        self.dirty.retain(|&(owner, i), _| owner != id || i < stop);
        let n = self.state.edit(id)?;
        n.records.split_off(&stop);
        n.attr.allocated = n.records.values().map(|r| r.blocks()).sum();
        Ok(())
    }
}
