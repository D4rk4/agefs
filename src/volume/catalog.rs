use super::*;

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (out, tail) = self.0.split_at_checked(n).ok_or(Error::Corrupt)?;
        self.0 = tail;
        Ok(out)
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

impl State {
    pub(super) fn serialize(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        macro_rules! put { ($($v:expr),*) => { $(bytes.extend_from_slice(&$v.to_le_bytes());)* } }
        put!(self.next, (self.nodes.len() as u64));
        for n in self.nodes.values() {
            let a = n.attr;
            put!(
                a.id,
                a.mode,
                a.uid,
                a.gid,
                a.links,
                a.size,
                a.mtime,
                a.ctime,
                (n.names.len() as u32),
                (n.records.len() as u32)
            );
            for (name, id) in &n.names {
                put!(id);
                bytes.push(name.len() as u8);
                bytes.extend_from_slice(name);
            }
            for (index, r) in &n.records {
                put!(index, r.ptr.block, r.stored);
                bytes.push(r.codec as u8);
                bytes.extend_from_slice(&r.ptr.digest);
            }
            if bytes.len() > MAX_CATALOG {
                return Err(Error::TooLarge);
            }
        }
        if !self.streams.is_empty() {
            put!((self.streams.len() as u64));
            for ((owner, name), id) in &self.streams {
                put!(owner, id);
                bytes.push(name.len() as u8);
                bytes.extend_from_slice(name);
            }
            if bytes.len() > MAX_CATALOG {
                return Err(Error::TooLarge);
            }
        }
        Ok(bytes)
    }
    pub(super) fn deserialize(data: &[u8], named: bool) -> Result<Self> {
        let mut reader = Reader(data);
        let mut state = Self {
            streams: BTreeMap::new(),
            next: reader.u64()?,
            nodes: BTreeMap::new(),
        };
        for _ in 0..reader.u64()? {
            let attr = Attr {
                id: reader.u64()?,
                mode: reader.u32()?,
                uid: reader.u32()?,
                gid: reader.u32()?,
                links: reader.u32()?,
                size: reader.u64()?,
                mtime: reader.u64()? as i64,
                ctime: reader.u64()? as i64,
                allocated: 0,
            };
            let mut node = Node {
                owner: None,
                attr,
                names: BTreeMap::new(),
                records: BTreeMap::new(),
            };
            let names = reader.u32()?;
            let records = reader.u32()?;
            for _ in 0..names {
                let child = reader.u64()?;
                let len = reader.take(1)?[0];
                let key = reader.take(len as usize)?;
                if !valid_name(key) || node.names.insert(key.to_vec(), child).is_some() {
                    return Err(Error::Corrupt);
                }
            }
            for _ in 0..records {
                let index = reader.u64()?;
                let block = reader.u64()?;
                let stored = reader.u32()?;
                let codec = match reader.take(1)?[0] {
                    0 => Codec::Raw,
                    2 => Codec::Zle,
                    3 if cfg!(feature = "host-zstd") => Codec::Zstd,
                    _ => return Err(Error::Unsupported),
                };
                let digest = reader.take(32)?.try_into().unwrap();
                let r = Record {
                    ptr: Pointer { block, digest },
                    stored,
                    codec,
                };
                if node.records.insert(index, r).is_some() {
                    return Err(Error::Corrupt);
                }
                node.attr.allocated += r.blocks();
            }
            if state.nodes.insert(attr.id, Arc::new(node)).is_some() {
                return Err(Error::Corrupt);
            }
        }
        if named {
            let count = reader.u64()?;
            if count == 0 {
                return Err(Error::Corrupt);
            }
            for _ in 0..count {
                let owner = reader.u64()?;
                let id = reader.u64()?;
                let len = reader.take(1)?[0];
                state.edit(id).map_err(|_| Error::Corrupt)?.owner = Some(owner);
                if state
                    .streams
                    .insert((owner, reader.take(len as usize)?.to_vec()), id)
                    .is_some()
                {
                    return Err(Error::Corrupt);
                }
            }
        }
        if !reader.0.is_empty() {
            return Err(Error::Corrupt);
        }
        Ok(state)
    }
    /// Walk from the root without recursion and claim each data extent once.
    pub(super) fn validate(&self, geo: Geometry, used: &mut Map) -> Result<()> {
        let unit = geo.unit() as u64;
        let mut links = BTreeMap::<u64, u32>::new();
        let mut dirs = BTreeSet::new();
        let mut todo = vec![ROOT];
        while let Some(id) = todo.pop() {
            let node = self.nodes.get(&id).ok_or(Error::Corrupt)?;
            if !dirs.insert(id)
                || !node.attr.directory()
                || node.attr.size != 0
                || !node.records.is_empty()
            {
                return Err(Error::Corrupt);
            }
            let mut nlink = 2;
            for &child in node.names.values() {
                let target = self.nodes.get(&child).ok_or(Error::Corrupt)?;
                if target.attr.directory() {
                    nlink += 1;
                    todo.push(child);
                } else {
                    *links.entry(child).or_default() += 1;
                }
            }
            if node.attr.links != nlink {
                return Err(Error::Corrupt);
            }
        }
        self.verify_streams(&mut links)?;
        for (&id, n) in &self.nodes {
            let a = n.attr;
            if id == 0 || id >= self.next || a.size > MAX_FILE {
                return Err(Error::Corrupt);
            }
            if a.directory() {
                if !dirs.contains(&id) || a.mode & !0o7777 != DIRECTORY {
                    return Err(Error::Corrupt);
                }
                continue;
            }
            if !n.names.is_empty()
                || a.mode & !0o7777 != REGULAR
                || links.get(&id) != Some(&a.links)
            {
                return Err(Error::Corrupt);
            }
            for (&index, &r) in &n.records {
                if index >= a.size.div_ceil(unit) || r.stored == 0 {
                    return Err(Error::Corrupt);
                }
                match r.codec {
                    Codec::Raw if u64::from(r.stored) == unit => (),
                    Codec::Zle if geo.policy == Policy::Zle && r.blocks() < unit / BLOCK as u64 => {
                    }
                    Codec::Zstd
                        if geo.policy == Policy::Zstd && r.blocks() < unit / BLOCK as u64 => {}
                    _ => return Err(Error::Corrupt),
                }
                used.claim(r.ptr.block, r.blocks())?;
            }
        }
        Ok(())
    }
}
