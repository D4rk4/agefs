//! Single-record crash lab on a dedicated 34-block device.
//! The caller owns exclusive device access. Remount after any I/O failure.
use crate::*;
pub trait Device {
    /// Read from the beginning of a block. Slice lengths may be unaligned.
    fn read(&mut self, block: u64, dst: &mut [u8]) -> Result<()>;
    /// Preserve other blocks, including the active bank.
    fn write(&mut self, block: u64, data: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    generation: u64,
    slot: u64,
}
impl Head {
    pub fn generation(self) -> u64 {
        self.generation
    }
    /// Only for a blank device. First commit writes slot 0.
    pub fn blank() -> Self {
        Self {
            generation: 0,
            slot: 1,
        }
    }
    pub fn commit(
        &mut self,
        dev: &mut impl Device,
        src: &[u8],
        policy: Policy,
        scratch: &mut [u8],
        header: &mut [u8; BLOCK],
    ) -> Result<()> {
        let generation = self.generation.checked_add(1).ok_or(Error::Exhausted)?;
        let slot = 1 - self.slot;
        let (codec, data) = encode(src, policy, scratch)?;
        header.fill(0);
        header[..4].copy_from_slice(b"AGE0");
        header[4] = codec as u8;
        header[5] = slot as u8;
        header[8..16].copy_from_slice(&generation.to_le_bytes());
        for (p, n) in [
            (16, src.len() as u32),
            (20, data.len() as u32),
            (24, crc32c(data)),
        ] {
            header[p..p + 4].copy_from_slice(&n.to_le_bytes());
        }
        let sum = crc32c(&header[..28]);
        header[28..32].copy_from_slice(&sum.to_le_bytes());
        if !data.is_empty() {
            dev.write(2 + 16 * slot, data)?;
        }
        dev.flush()?;
        dev.write(slot, header)?;
        dev.flush()?;
        *self = Self { generation, slot };
        Ok(())
    }
}
fn field(h: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(h[p..p + 4].try_into().unwrap())
}
/// Returns the newest intact record. Never silently downgrade on missing codecs.
pub fn mount(
    dev: &mut impl Device,
    out: &mut [u8],
    scratch: &mut [u8],
    header: &mut [u8; BLOCK],
) -> Result<(Head, usize)> {
    let mut candidates = [(0u64, 0u64, [0u8; 32]); 2];
    for slot in 0..2 {
        dev.read(slot, header)?;
        if &header[..4] != b"AGE0"
            || header[5] != slot as u8
            || field(header, 28) != crc32c(&header[..28])
        {
            continue;
        }
        let generation = u64::from_le_bytes(header[8..16].try_into().unwrap());
        candidates[slot as usize] = (generation, slot, header[..32].try_into().unwrap());
    }
    if candidates[0].0 < candidates[1].0 {
        candidates.swap(0, 1)
    }
    for (generation, slot, h) in candidates {
        if generation == 0 {
            continue;
        }
        let (n, k) = (field(&h, 16) as usize, field(&h, 20) as usize);
        if n == 0 || n > MAX || !n.is_multiple_of(BLOCK) || k > n {
            continue;
        }
        let codec = match h[4] {
            0 => Codec::Raw,
            1 => Codec::Hole,
            2 => Codec::Zle,
            3 => Codec::Zstd,
            _ => return Err(Error::Unsupported),
        };
        let dst = out.get_mut(..n).ok_or(Error::Scratch)?;
        let block = 2 + 16 * slot;
        if codec == Codec::Raw {
            if k != n {
                continue;
            }
            dev.read(block, dst)?;
            if crc32c(dst) != field(&h, 24) {
                continue;
            }
        } else {
            let data = scratch.get_mut(..k).ok_or(Error::Scratch)?;
            if k != 0 {
                dev.read(block, data)?;
            }
            if crc32c(data) != field(&h, 24) {
                continue;
            }
            match decode(codec, data, dst) {
                Ok(()) => (),
                Err(Error::Invalid) => continue,
                Err(e) => return Err(e),
            }
        }
        return Ok((Head { generation, slot }, n));
    }
    Err(Error::Invalid)
}
