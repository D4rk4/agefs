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

    fn name(&mut self) -> Result<&'a [u8]> {
        let len = self.take(1)?[0];
        self.take(len as usize)
    }
    fn attr(&mut self) -> Result<Attr> {
        let attr = Attr {
            id: self.u64()?,
            mode: self.u32()?,
            uid: self.u32()?,
            gid: self.u32()?,
            links: self.u32()?,
            size: self.u64()?,
            mtime: self.u64()? as i64,
            ctime: self.u64()? as i64,
            allocated: 0,
        };
        Ok(attr)
    }
    fn codec(&mut self) -> Result<Codec> {
        match self.take(1)?[0] {
            0 => Ok(Codec::Raw),
            2 => Ok(Codec::Zle),
            #[cfg(feature = "host-zstd")]
            3 => Ok(Codec::Zstd),
            _ => Err(Error::Unsupported),
        }
    }
    fn record(&mut self) -> Result<(u64, Record)> {
        let index = self.u64()?;
        let block = self.u64()?;
        let stored = self.u32()?;
        let codec = self.codec()?;
        let digest = self.take(32)?.try_into().unwrap();
        let r = Record {
            ptr: Pointer { block, digest },
            stored,
            codec,
        };
        Ok((index, r))
    }
    fn entries(&mut self, node: &mut Node, names: u32) -> Result<()> {
        for _ in 0..names {
            let child = self.u64()?;
            let key = self.name()?;
            if !valid_name(key) || node.names.insert(key.to_vec(), child).is_some() {
                return Err(Error::Corrupt);
            }
        }
        Ok(())
    }
    fn node(&mut self) -> Result<Node> {
        let attr = self.attr()?;
        let mut node = Node {
            owner: None,
            attr,
            names: BTreeMap::new(),
            records: BTreeMap::new(),
        };
        let names = self.u32()?;
        let records = self.u32()?;
        self.entries(&mut node, names)?;
        for _ in 0..records {
            let (index, r) = self.record()?;
            if node.records.insert(index, r).is_some() {
                return Err(Error::Corrupt);
            }
            node.attr.allocated += r.blocks();
        }
        Ok(node)
    }
    fn streams(&mut self, state: &mut State) -> Result<()> {
        let count = self.u64()?;
        if count == 0 {
            return Err(Error::Corrupt);
        }
        for _ in 0..count {
            let owner = self.u64()?;
            let id = self.u64()?;
            let name = self.name()?;
            state.edit(id).map_err(|_| Error::Corrupt)?.owner = Some(owner);
            if state.streams.insert((owner, name.to_vec()), id).is_some() {
                return Err(Error::Corrupt);
            }
        }
        Ok(())
    }
}

impl State {
    pub(super) fn serialize(&self) -> Result<Vec<u8>> {
        self.encode_catalog(MAX_CATALOG)
    }
    pub(super) fn encode_catalog(&self, limit: usize) -> Result<Vec<u8>> {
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
            if bytes.len() > limit {
                return Err(Error::TooLarge);
            }
        }
        if !self.streams.is_empty() {
            put!((self.streams.len() as u64));
            for ((owner, name), id) in &self.streams {
                put!(owner, id);
                bytes.push(name.len() as u8);
                bytes.extend_from_slice(name);
                if bytes.len() > limit {
                    return Err(Error::TooLarge);
                }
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
            let node = reader.node()?;
            if state.nodes.insert(node.attr.id, Arc::new(node)).is_some() {
                return Err(Error::Corrupt);
            }
        }
        if named {
            reader.streams(&mut state)?;
        }
        if !reader.0.is_empty() {
            return Err(Error::Corrupt);
        }
        Ok(state)
    }

    fn valid_object(&self, id: u64, size: u64) -> bool {
        id > 0 && id < self.next && size <= MAX_FILE
    }
    fn directories(&self, dirs: &mut BTreeSet<u64>, links: &mut BTreeMap<u64, u32>) -> Result<()> {
        let mut todo = vec![ROOT];
        while let Some(id) = todo.pop() {
            let node = self.nodes.get(&id).ok_or(Error::Corrupt)?;
            if !dirs.insert(id) || !node.is_directory() {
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
        Ok(())
    }
    /// Walk from the root without recursion and claim each data extent once.
    pub(super) fn validate(&self, geo: Geometry, used: &mut Map) -> Result<()> {
        let mut links = BTreeMap::<u64, u32>::new();
        let mut dirs = BTreeSet::new();
        self.directories(&mut dirs, &mut links)?;
        self.verify_streams(&mut links)?;
        for (&id, n) in &self.nodes {
            let a = n.attr;
            if !self.valid_object(id, a.size) {
                return Err(Error::Corrupt);
            }
            if a.directory() {
                if !dirs.contains(&id) || a.mode & !0o7777 != DIRECTORY {
                    return Err(Error::Corrupt);
                }
                continue;
            }
            n.validate_file(geo, links.get(&id), used)?;
        }
        Ok(())
    }
}
impl Node {
    fn is_directory(&self) -> bool {
        self.attr.directory() && self.attr.size == 0 && self.records.is_empty()
    }
    fn validate_file(&self, geo: Geometry, links: Option<&u32>, used: &mut Map) -> Result<()> {
        let unit = geo.unit() as u64;
        let a = self.attr;
        if !self.names.is_empty() || a.mode & !0o7777 != REGULAR || links != Some(&a.links) {
            return Err(Error::Corrupt);
        }
        for (&index, &r) in &self.records {
            if index >= a.size.div_ceil(unit) || r.stored == 0 {
                return Err(Error::Corrupt);
            }
            r.validate_codec(geo)?;
            used.claim(r.ptr.block, r.blocks())?;
        }
        Ok(())
    }
}
impl Record {
    fn validate_codec(self, geo: Geometry) -> Result<()> {
        let unit = geo.unit() as u64;
        match self.codec {
            Codec::Raw if u64::from(self.stored) == unit => (),
            Codec::Zle if geo.policy == Policy::Zle && self.blocks() < unit / BLOCK as u64 => {}
            Codec::Zstd if geo.policy == Policy::Zstd && self.blocks() < unit / BLOCK as u64 => {}
            _ => return Err(Error::Corrupt),
        }
        Ok(())
    }
}
