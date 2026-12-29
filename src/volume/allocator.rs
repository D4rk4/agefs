use super::*;

/// One bit per physical block. Reconstructed from each verified root.
#[derive(Clone)]
pub(super) struct Map {
    bits: Vec<u8>,
    blocks: u64,
    free: u64,
    pub(super) cursor: u64,
}
impl Map {
    pub fn new(blocks: u64) -> Result<Self> {
        if !(32..=1 << 28).contains(&blocks) {
            return Err(Error::Invalid);
        }
        let mut map = Self {
            bits: vec![0; blocks.div_ceil(8) as usize],
            blocks,
            free: blocks,
            cursor: 2,
        };
        map.claim(0, 2)?;
        Ok(map)
    }
    fn used(&self, n: u64) -> bool {
        self.bits[n as usize / 8] & (1 << (n % 8)) != 0
    }
    pub fn claim(&mut self, start: u64, count: u64) -> Result<()> {
        if count == 0 || start >= self.blocks || count > self.blocks - start {
            return Err(Error::Corrupt);
        }
        for p in start..start + count {
            if self.used(p) {
                return Err(Error::Corrupt);
            }
            self.bits[p as usize / 8] |= 1 << (p % 8);
            self.free -= 1;
        }
        Ok(())
    }
    pub fn union(&mut self, other: &Self) {
        for (byte, prev) in self.bits.iter_mut().zip(&other.bits) {
            self.free -= (*prev & !*byte).count_ones() as u64;
            *byte |= *prev;
        }
    }
    pub fn free(&self) -> u64 {
        self.free
    }
    fn next_cursor(&self, end: u64) -> u64 {
        if end == self.blocks {
            2
        } else {
            end
        }
    }
    pub fn take(&mut self, count: u64) -> Result<u64> {
        if self.free < count || count == 0 {
            return Err(Error::Exhausted);
        }
        for (mut p, end) in [
            (self.cursor, self.blocks),
            (2, self.blocks.min(self.cursor + count - 1)),
        ] {
            while p + count <= end {
                if p % 8 == 0 && self.bits[p as usize / 8] == 255 {
                    p += 8;
                    continue;
                }
                if let Some(busy) = (p..p + count).find(|&b| self.used(b)) {
                    p = busy + 1;
                    continue;
                }
                self.claim(p, count)?;
                self.cursor = self.next_cursor(p + count);
                return Ok(p);
            }
        }
        Err(Error::Exhausted)
    }
}
