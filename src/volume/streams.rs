//! Named data is attached to an object, independent of its directory names.
//! Internal stream IDs address storage. NT handles expose the owner's ID.
use super::*;

pub(super) const NAMED_DATA: u64 = 1 << 2;

fn valid_stream(name: &[u8]) -> bool {
    valid_name(name) && !name.contains(&b':') && !name.contains(&b'\\')
}

impl State {
    pub(super) fn hidden(&self, id: u64) -> bool {
        self.nodes.get(&id).is_some_and(|n| n.owner.is_some())
    }
    pub(super) fn stream(&self, owner: u64, name: &[u8]) -> Result<u64> {
        self.streams
            .get(&(owner, name.to_vec()))
            .copied()
            .ok_or(Error::NotFound)
    }
    pub(super) fn verify_streams(&self, links: &mut BTreeMap<u64, u32>) -> Result<()> {
        let owners: BTreeSet<_> = self.streams.keys().map(|k| k.0).collect();
        for ((owner, name), &storage) in &self.streams {
            if !valid_stream(name) || !self.nodes.contains_key(owner) || owners.contains(&storage) {
                return Err(Error::Corrupt);
            }
            let n = self.nodes.get(&storage).ok_or(Error::Corrupt)?;
            if n.attr.directory() || links.insert(storage, 1).is_some() {
                return Err(Error::Corrupt);
            }
        }
        Ok(())
    }
}
impl<D: Device> Volume<D> {
    pub fn stream(&self, owner: u64, name: &[u8]) -> Result<u64> {
        self.current.state.stream(owner, name)
    }
    pub fn streams(&self, owner: u64) -> Result<impl Iterator<Item = (&[u8], u64)> + '_> {
        self.current.state.node(owner)?;
        Ok(self
            .current
            .state
            .streams
            .range((owner, Vec::new())..)
            .take_while(move |((id, _), _)| *id == owner)
            .map(|((_, name), &id)| (name.as_slice(), id)))
    }
}
impl<D: Device> Transaction<'_, D> {
    pub fn create_stream(&mut self, owner: u64, name: &[u8]) -> Result<u64> {
        if !valid_stream(name) || self.state.hidden(owner) {
            return Err(Error::Invalid);
        }
        let a = self.state.node(owner)?.attr;
        if self.state.stream(owner, name).is_ok() {
            return Err(Error::Exists);
        }
        let id = self.allocate(REGULAR | (a.mode & 0o777), a.uid, a.gid)?;
        self.state.edit(id)?.owner = Some(owner);
        self.state.streams.insert((owner, name.to_vec()), id);
        self.touch(owner)?;
        Ok(id)
    }
    pub fn remove_stream(&mut self, owner: u64, name: &[u8]) -> Result<()> {
        let id = self
            .state
            .streams
            .remove(&(owner, name.to_vec()))
            .ok_or(Error::NotFound)?;
        self.discard(id);
        self.touch(owner)?;
        Ok(())
    }
    pub(super) fn discard(&mut self, id: u64) {
        self.state.nodes.remove(&id);
        self.dirty.retain(|(owner, _), _| *owner != id);
    }
    pub(super) fn discard_file(&mut self, id: u64) {
        let remove: Vec<u64> = self
            .state
            .streams
            .iter()
            .filter_map(|((owner, _), &s)| (*owner == id).then_some(s))
            .collect();
        self.state.streams.retain(|(owner, _), _| *owner != id);
        for stream in remove {
            self.discard(stream)
        }
        self.discard(id);
    }
}
