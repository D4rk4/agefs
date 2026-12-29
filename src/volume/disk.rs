use super::*;
const CHECK: usize = BLOCK - 32;
const POINTERS: usize = BLOCK / 40 - 1;
const MAGIC: &[u8; 4] = b"AGE2";

fn u64_at(bytes: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap())
}
fn put(buf: &mut [u8], i: usize, n: u64) {
    buf[i..i + 8].copy_from_slice(&n.to_le_bytes());
}
fn pointer(bytes: &[u8], i: usize) -> Pointer {
    Pointer {
        block: u64_at(bytes, i),
        digest: bytes[i + 8..i + 40].try_into().unwrap(),
    }
}
fn set_pointer(buf: &mut [u8], i: usize, p: Pointer) {
    put(buf, i, p.block);
    buf[i + 8..i + 40].copy_from_slice(&p.digest);
}
fn seal(buf: &mut [u8; BLOCK]) {
    let digest = hash(&buf[..CHECK]);
    buf[CHECK..].copy_from_slice(&digest)
}
fn policy_id(policy: Policy) -> u8 {
    match policy {
        Policy::Off => 0,
        Policy::Zle => 1,
        Policy::Zstd => 2,
    }
}
fn header(s: &Snapshot, head: Pointer, len: usize) -> [u8; BLOCK] {
    let mut h = [0; BLOCK];
    h[..4].copy_from_slice(MAGIC);
    h[4] = s.slot;
    h[5] = policy_id(s.geo.policy);
    h[6] = 1;
    put(&mut h, 8, s.generation);
    put(&mut h, 16, s.geo.blocks);
    h[24..40].copy_from_slice(&s.geo.uuid);
    put(&mut h, 40, len as u64);
    put(&mut h, 48, s.used.cursor);
    put(&mut h, 56, s.geo.compatible);
    if !s.state.streams.is_empty() {
        put(&mut h, 72, streams::NAMED_DATA);
    }
    set_pointer(&mut h, 128, head);
    seal(&mut h);
    h
}
fn checked_page(
    dev: &mut impl Device,
    p: Pointer,
    map: &mut Map,
    buf: &mut [u8; BLOCK],
) -> Result<()> {
    map.claim(p.block, 1)?;
    dev.read(p.block, buf)?;
    if hash(buf) != p.digest {
        return Err(Error::Corrupt);
    }
    Ok(())
}
fn read_header(dev: &mut impl Device, slot: u8) -> Result<[u8; BLOCK]> {
    let mut h = [0; BLOCK];
    dev.read(slot.into(), &mut h)?;
    if (&h[..4] == b"AGE1" || &h[..4] == b"AGE0") && h[CHECK..].iter().all(|&b| b == 0) {
        return Err(Error::Unsupported);
    }
    if hash(&h[..CHECK]) != h[CHECK..] {
        return Err(Error::Corrupt);
    }
    Ok(h)
}
fn check_features(h: &[u8; BLOCK]) -> Result<()> {
    if &h[..4] != MAGIC
        || h[6] != 1
        || h[7] != 0
        || u64_at(h, 72) & !streams::NAMED_DATA != 0
        || u64_at(h, 120) != 0
        || h[168..CHECK].iter().any(|&v| v != 0)
    {
        return Err(Error::Unsupported);
    }
    Ok(())
}
fn geometry(h: &[u8; BLOCK], blocks: u64) -> Result<Geometry> {
    check_features(h)?;
    let geo = Geometry {
        blocks,
        uuid: h[24..40].try_into().unwrap(),
        policy: match h[5] {
            0 => Policy::Off,
            1 => Policy::Zle,
            2 if cfg!(feature = "host-zstd") => Policy::Zstd,
            _ => return Err(Error::Unsupported),
        },
        compatible: u64_at(h, 56),
        ro: u64_at(h, 64) | u64::from(h[80..120].iter().any(|&v| v != 0)),
    };
    Ok(geo)
}
fn dimensions(h: &[u8; BLOCK], blocks: u64, slot: u8) -> Result<(u64, usize, u64)> {
    if u64_at(h, 16) != blocks {
        return Err(Error::Invalid);
    }
    let generation = u64_at(h, 8);
    let len = u64_at(h, 40);
    let cursor = u64_at(h, 48);
    if h[4] != slot
        || generation == 0
        || len == 0
        || len > MAX_CATALOG as u64
        || len > blocks * BLOCK as u64
        || !(2..blocks).contains(&cursor)
    {
        return Err(Error::Corrupt);
    }
    Ok((generation, len as usize, cursor))
}
fn index_pages(
    dev: &mut impl Device,
    used: &mut Map,
    mut head: Pointer,
    count: usize,
) -> Result<Vec<Pointer>> {
    let mut pages = Vec::new();

    let mut buf = [0; BLOCK];

    while pages.len() < count {
        checked_page(dev, head, used, &mut buf)?;
        let take = POINTERS.min(count - pages.len());
        for i in 1..=take {
            pages.push(pointer(&buf, i * 40));
        }
        head = pointer(&buf, 0);
    }
    if head.block != 0 || head.digest != [0; 32] {
        return Err(Error::Corrupt);
    }
    Ok(pages)
}
fn read_catalog(
    dev: &mut impl Device,
    used: &mut Map,
    pages: &[Pointer],
    len: usize,
    named: bool,
) -> Result<State> {
    let mut buf = [0; BLOCK];
    let mut bytes = Vec::with_capacity(pages.len() * BLOCK);
    for &p in pages {
        checked_page(dev, p, used, &mut buf)?;
        bytes.extend_from_slice(&buf);
    }
    State::deserialize(&bytes[..len], named)
}
fn scrub(dev: &mut impl Device, state: &State, geo: Geometry) -> Result<()> {
    let mut unit = vec![0; geo.unit()];
    for n in state.nodes.values() {
        for (&index, &rec) in &n.records {
            load_record(dev, rec, &mut unit)?;
            let valid = (n.attr.size - index * geo.unit() as u64).min(geo.unit() as u64) as usize;
            if unit[valid..].iter().any(|&b| b != 0) {
                return Err(Error::Corrupt);
            }
        }
    }

    Ok(())
}
impl State {
    fn checked_bytes(&self, geo: Geometry, used: &mut Map) -> Result<Vec<u8>> {
        self.validate(geo, used)?;
        self.serialize()
    }
    fn check(
        &self,
        dev: &mut impl Device,
        geo: Geometry,
        used: &mut Map,
        verify: bool,
    ) -> Result<()> {
        self.validate(geo, used)?;
        if verify {
            scrub(dev, self, geo)?;
        }
        Ok(())
    }
}
fn load(
    dev: &mut impl Device,
    blocks: u64,
    slot: u8,
    verify: bool,
    readonly: &mut bool,
) -> Result<Snapshot> {
    let h = read_header(dev, slot)?;
    let geo = geometry(&h, blocks)?;
    // An authenticated read-only guard survives fallback to an older snapshot.
    *readonly |= geo.ro != 0;
    let (generation, len, cursor) = dimensions(&h, blocks, slot)?;
    let mut used = Map::new(blocks)?;
    used.cursor = cursor;
    let pages = index_pages(dev, &mut used, pointer(&h, 128), len.div_ceil(BLOCK))?;
    let state = read_catalog(dev, &mut used, &pages, len, u64_at(&h, 72) != 0)?;
    state.check(dev, geo, &mut used, verify)?;
    Ok(Snapshot {
        state,
        generation,
        slot,
        geo,
        used,
        header: h,
        pages,
    })
}

/// Bound staging memory even if a large transaction spans many runs.
struct Writer<'a, D> {
    dev: &'a mut D,
    free: Map,
    limits: Limits,
    writes: Vec<io::Write>,
    data: Vec<u8>,
}
impl<D: Device> Writer<'_, D> {
    fn records(
        &mut self,
        state: &mut State,
        geo: Geometry,
        dirty: BTreeMap<(u64, u64), Vec<u8>>,
    ) -> Result<bool> {
        let mut scratch = vec![0; geo.unit() - BLOCK];
        let mut allocated = false;
        for ((id, index), buf) in dirty {
            let node = state.edit(id)?;
            if let Some(old) = node.records.remove(&index) {
                node.attr.allocated -= old.blocks();
            }
            if buf.iter().all(|&b| b == 0) {
                continue;
            }
            let (codec, data) = encode(&buf, geo.policy, &mut scratch)?;
            let ptr = self.store(data)?;
            let r = Record {
                ptr,
                stored: data.len() as u32,
                codec,
            };
            node.attr.allocated += r.blocks();
            node.records.insert(index, r);
            allocated = true;
        }
        Ok(allocated)
    }
    fn pages(&mut self, bytes: &[u8], old: &[Pointer], used: &mut Map) -> Result<Vec<Pointer>> {
        let mut pages = Vec::new();
        let mut buf = [0; BLOCK];
        for (i, page) in bytes.chunks(BLOCK).enumerate() {
            buf[..page.len()].copy_from_slice(page);
            buf[page.len()..].fill(0);
            let p = match old.get(i) {
                Some(p) if p.digest == hash(&buf) => *p,
                _ => self.store(&buf)?,
            };
            used.claim(p.block, 1)?;
            pages.push(p);
        }
        Ok(pages)
    }
    fn index(&mut self, pages: &[Pointer], used: &mut Map, grew: bool) -> Result<Pointer> {
        let mut buf = [0; BLOCK];
        let mut head = Pointer {
            block: 0,
            digest: [0; 32],
        };
        for chunk in pages.chunks(POINTERS).rev() {
            buf.fill(0);
            set_pointer(&mut buf, 0, head);
            for (i, &p) in chunk.iter().enumerate() {
                set_pointer(&mut buf, (i + 1) * 40, p);
            }
            head = self.store(&buf)?;
            used.claim(head.block, 1)?;
        }
        self.finish(used, pages.len(), grew)?;
        Ok(head)
    }
    fn finish(&mut self, used: &mut Map, pages: usize, grew: bool) -> Result<()> {
        if grew && self.free.free() < (pages + pages.div_ceil(POINTERS)) as u64 {
            return Err(Error::Exhausted);
        }
        used.cursor = self.free.cursor;
        self.drain()
    }
    fn drain(&mut self) -> Result<()> {
        let mut commands = [io::Run::default(); 32];
        let mut input = &self.writes[..];
        let mut bytes = &self.data[..];
        while !input.is_empty() {
            let batch = io::plan(input, &mut commands, self.limits)?;
            // Validated nonzero limits and nonempty input guarantee progress.
            debug_assert_ne!(batch.consumed, 0);
            let runs = &commands[..batch.commands];
            let n = runs.iter().map(|r| r.blocks as usize * BLOCK).sum();
            let (part, tail) = bytes.split_at(n);
            self.dev.submit(runs, part)?;
            bytes = tail;
            input = &input[batch.consumed..];
        }
        self.writes.clear();
        self.data.clear();
        Ok(())
    }
    fn store(&mut self, data: &[u8]) -> Result<Pointer> {
        let size = physical(data.len());
        let target = (self.limits.blocks as usize).min(256) * self.limits.depth.min(32) * BLOCK;
        if self.data.len() + size > target.min(1024 * 1024) {
            self.drain()?;
        }
        let blocks = (size / BLOCK) as u64;
        let start = self.free.take(blocks)?;
        let digest = payload_hash(self.dev, data)?;
        let mut extent = io::FreshExtent::new(start, blocks)?;
        let mut left = size;
        while left != 0 {
            let part = left.min(self.limits.blocks as usize * BLOCK);
            self.writes.push(extent.reserve(part, false)?);
            left -= part;
        }
        let end = self.data.len() + size;
        self.data.extend_from_slice(data);
        self.data.resize(end, 0);
        Ok(Pointer {
            block: start,
            digest,
        })
    }
}
fn format_target(dev: &mut impl Device, policy: Policy) -> Result<()> {
    if dev.write_model() == WriteModel::SequentialRequired {
        return Err(Error::ReadOnly);
    }
    #[cfg(feature = "host-zstd")]
    let _ = policy;
    #[cfg(not(feature = "host-zstd"))]
    if policy == Policy::Zstd {
        return Err(Error::Unsupported);
    }
    for slot in 0..2 {
        let mut buf = [0; BLOCK];
        dev.read(slot, &mut buf)?;
        if buf != [0; BLOCK] {
            return Err(Error::Exists);
        }
    }
    Ok(())
}
fn order(active: &mut Snapshot, s: &mut Snapshot) -> Result<()> {
    if active.generation.abs_diff(s.generation) != 1
        || active.geo.uuid != s.geo.uuid
        || active.geo.policy != s.geo.policy
    {
        return Err(Error::Corrupt);
    }
    if s.generation > active.generation {
        core::mem::swap(active, s);
    }
    Ok(())
}
fn check_image(blocks: u64, limits: Limits) -> Result<()> {
    if !(32..=1 << 28).contains(&blocks) {
        return Err(Error::Invalid);
    }
    check_limits(limits)
}
fn check_limits(limits: Limits) -> Result<()> {
    if limits.depth == 0 || !limits.usable() {
        return Err(Error::Invalid);
    }
    Ok(())
}

impl<D: Device> Volume<D> {
    /// Caller supplies a NEW zeroed region. The host mkfs uses create_new.
    pub fn format(
        mut dev: D,
        blocks: u64,
        uuid: [u8; 16],
        policy: Policy,
        limits: Limits,
        owner: (u32, u32),
        now: i64,
    ) -> Result<Self> {
        check_limits(limits)?;
        let used = Map::new(blocks)?;
        format_target(&mut dev, policy)?;
        let root = Node::new(ROOT, DIRECTORY | 0o755, owner.0, owner.1, now);
        let state = State {
            streams: BTreeMap::new(),
            next: 2,
            nodes: BTreeMap::from([(ROOT, Arc::new(root))]),
        };
        let geo = Geometry {
            blocks,
            uuid,
            policy,
            compatible: 0,
            ro: 0,
        };
        let current = Snapshot {
            generation: 0,
            slot: 1,
            state: state.clone(),
            geo,
            used,
            pages: Vec::new(),
            header: [0; BLOCK],
        };
        let mut vol = Self {
            dev,
            current,
            previous: None,
            stopped: false,
            readonly: false,
            limits,
        };
        vol.publish(state, BTreeMap::new())?;
        vol.previous = None;
        vol.repair()?;
        Ok(vol)
    }
    /// Always verify metadata and reachability. Full scans additionally read,
    /// verify and decode every live record of both roots.
    pub fn open(mut dev: D, blocks: u64, limits: Limits, verify: bool) -> Result<Self> {
        check_image(blocks, limits)?;
        let mut best: Option<Snapshot> = None;
        let mut previous = None;
        let mut readonly = dev.write_model() == WriteModel::SequentialRequired;
        for i in 0..2 {
            let mut s = match load(&mut dev, blocks, i, verify, &mut readonly) {
                Err(Error::Corrupt) => continue,
                other => other?,
            };

            if let Some(active) = best.as_mut() {
                order(active, &mut s)?;
                previous = Some(s.used);
            } else {
                best = Some(s);
            }
        }
        Ok(Self {
            dev,
            current: best.ok_or(Error::Corrupt)?,
            previous,
            limits,
            readonly,
            stopped: false,
        })
    }

    pub(super) fn allow_change(&self) -> Result<()> {
        if self.read_only() {
            return Err(Error::ReadOnly);
        }
        Ok(())
    }
    /// Replicate a single fully verified snapshot into the damaged slot.
    pub fn repair(&mut self) -> Result<()> {
        self.allow_change()?;
        if self.healthy() {
            return Ok(());
        }
        let mut s = load(
            &mut self.dev,
            self.current.geo.blocks,
            self.current.slot,
            true,
            &mut self.readonly,
        )?;
        self.allow_change()?;
        s.slot = 1 - s.slot;
        s.generation = s.generation.checked_add(1).ok_or(Error::Exhausted)?;
        s.header[4] = s.slot;
        put(&mut s.header, 8, s.generation);
        seal(&mut s.header);
        self.install(s)
    }

    fn install(&mut self, next: Snapshot) -> Result<()> {
        self.stopped = true;
        self.dev.flush()?;
        self.dev.write(next.slot.into(), &next.header)?;
        self.dev.flush()?;
        let old = core::mem::replace(&mut self.current, next);
        self.previous = Some(old.used);
        self.stopped = false;
        Ok(())
    }

    pub(super) fn publish(
        &mut self,
        mut state: State,
        dirty: BTreeMap<(u64, u64), Vec<u8>>,
    ) -> Result<()> {
        let generation = self.generation().checked_add(1).ok_or(Error::Exhausted)?;
        let geo = self.current.geo;
        let free = self.available();
        let mut w = Writer {
            dev: &mut self.dev,
            limits: self.limits,
            free,
            writes: Vec::new(),
            data: Vec::new(),
        };
        let allocated = w.records(&mut state, geo, dirty)?;
        let mut used = Map::new(geo.blocks)?;
        let bytes = state.checked_bytes(geo, &mut used)?;
        let pages = w.pages(&bytes, &self.current.pages, &mut used)?;
        let grew = allocated || state.nodes.len() > self.current.state.nodes.len();
        let head = w.index(&pages, &mut used, grew)?;
        let mut next = Snapshot {
            generation,
            slot: 1 - self.current.slot,
            state,
            geo,
            pages,
            used,
            header: [0; BLOCK],
        };
        next.header = header(&next, head, bytes.len());
        self.install(next)
    }
}
