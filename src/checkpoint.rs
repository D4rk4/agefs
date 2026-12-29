//! Single-record crash lab on a dedicated 34-block device.
//! The caller owns exclusive device access. Remount after any I/O failure.
use crate::integrity::{hash, Digest};
use crate::io::WriteModel;
use crate::{decode, encode, Codec, Error, Policy, Result, BLOCK};

pub trait Device {
    /// Applies to the entire lab region. Fixed banks require overwritable LBAs.
    fn write_model(&self) -> WriteModel;
    /// Read from the beginning of a block. Slice lengths may be unaligned.
    fn read(&mut self, block: u64, dst: &mut [u8]) -> Result<()>;
    /// Preserve other blocks, including the active bank.
    fn write(&mut self, block: u64, data: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()>;

    /// Complete one planned batch before returning. A multi-queue adapter
    /// can submit independent commands concurrently and join all completions.
    fn submit(&mut self, runs: &[crate::io::Run], mut data: &[u8]) -> Result<()> {
        for run in runs {
            let (part, tail) = data
                .split_at_checked(run.blocks as usize * BLOCK)
                .ok_or(Error::Invalid)?;
            self.write(run.block, part)?;
            data = tail;
        }
        if !data.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    /// Optional synchronous engine for complete stored records >= 4 KiB.
    /// Return Ok(None) if unavailable or busy. Errors stop the transaction.
    /// A driver must validate the engine against portable BLAKE3 before use.
    /// All DMA and cache synchronization must finish before this returns.
    fn offload_blake3(&mut self, _stored: &[u8]) -> Result<Option<Digest>> {
        Ok(None)
    }
}

pub(crate) fn payload_hash(dev: &mut impl Device, stored: &[u8]) -> Result<Digest> {
    if stored.len() >= BLOCK {
        if let Some(digest) = dev.offload_blake3(stored)? {
            return Ok(digest);
        }
    }
    Ok(hash(stored))
}

/// Wire reservations only. No writer in this version enables these features.
/// All RO bits force read-only access. Any incompatible bit prohibits mounting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Features {
    pub compatible: u64,
    pub ro_compatible: u64,
    pub incompatible: u64,
}
impl Features {
    pub const RO_SHARED_EXTENTS: u64 = 1 << 0;
    pub const RO_DEDUP_INDEX: u64 = 1 << 1;
    pub const INCOMPAT_JOURNAL: u64 = 1 << 0;
    pub const INCOMPAT_ZONED_LAYOUT: u64 = 1 << 1;
}

const MAGIC: &[u8; 4] = b"AGE1";
const BLAKE3_256: u8 = 1;
const PREFIX: usize = 128;
const HEADER: usize = PREFIX + 32;
const EXT_ROOT: usize = 80;
const JOURNAL_LSN: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    generation: u64,
    slot: u8,
    features: Features,
    read_only: bool,
}
impl Head {
    pub fn generation(self) -> u64 {
        self.generation
    }
    pub fn features(self) -> Features {
        self.features
    }
    pub fn is_read_only(self) -> bool {
        self.read_only
    }

    /// Only for a blank device. First commit writes slot 0.
    pub fn blank() -> Self {
        Self {
            generation: 0,
            slot: 1,
            features: Features::default(),
            read_only: false,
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
        if self.read_only || dev.write_model() == WriteModel::SequentialRequired {
            return Err(Error::ReadOnly);
        }
        let generation = self.generation.checked_add(1).ok_or(Error::Exhausted)?;
        let slot = 1 - self.slot;
        let (codec, data) = encode(src, policy, scratch)?;
        let digest = payload_hash(dev, data)?;
        header.fill(0);
        header[..4].copy_from_slice(MAGIC);
        header[4] = codec as u8;
        header[5] = slot;
        header[6] = BLAKE3_256;
        header[8..16].copy_from_slice(&generation.to_le_bytes());
        header[16..20].copy_from_slice(&(src.len() as u32).to_le_bytes());
        header[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
        header[24..56].copy_from_slice(&digest);
        // Preserve all compatible hints. RW heads never carry any other features.
        header[56..64].copy_from_slice(&self.features.compatible.to_le_bytes());
        let sum = hash(&header[..PREFIX]);
        header[PREFIX..HEADER].copy_from_slice(&sum);
        publish(dev, slot, data, header)?;
        self.generation = generation;
        self.slot = slot;
        Ok(())
    }
}

fn bank(slot: u8) -> u64 {
    2 + 16 * u64::from(slot)
}
fn field(h: &[u8; PREFIX], p: usize) -> u64 {
    u64::from_le_bytes(h[p..p + 8].try_into().unwrap())
}

fn publish(dev: &mut impl Device, slot: u8, data: &[u8], header: &[u8; BLOCK]) -> Result<()> {
    if !data.is_empty() {
        dev.write(bank(slot), data)?;
    }
    dev.flush()?;
    dev.write(slot.into(), header)?;
    dev.flush()
}

fn prefix(slot: usize, header: &[u8; BLOCK]) -> Result<Option<[u8; PREFIX]>> {
    // An AGE0 header had two zero padding bytes and no data after byte 31.
    // A flipped low bit in the AGE1 magic alone is a torn header, not a legacy disk.
    if &header[..4] == b"AGE0"
        && header[6..8] == [0; 2]
        && header[32..HEADER].iter().all(|&b| b == 0)
    {
        return Err(Error::Unsupported);
    }
    if header[PREFIX..HEADER] != hash(&header[..PREFIX]) {
        return Ok(None);
    }
    if &header[..4] != MAGIC {
        return Err(Error::Unsupported);
    }
    if header[5] != slot as u8 {
        return Ok(None);
    }
    let prefix: &[u8; PREFIX] = header[..PREFIX].try_into().unwrap();
    Ok(Some(*prefix))
}
fn features(h: &[u8; PREFIX], read_only: &mut bool) -> Result<Features> {
    let features = Features {
        compatible: field(h, 56),
        ro_compatible: field(h, 64),
        incompatible: field(h, 72),
    };
    // Unsupported replay or layout semantics must stop even a read-only mount.
    if h[6] != BLAKE3_256 || h[7] != 0 || features.incompatible != 0 || field(h, JOURNAL_LSN) != 0 {
        return Err(Error::Unsupported);
    }
    // Unrecognized extension metadata must never be dropped on a rewrite.
    // Keep this restriction even if we recover an older payload.
    *read_only |= features.ro_compatible != 0 || h[EXT_ROOT..JOURNAL_LSN].iter().any(|&b| b != 0);
    Ok(features)
}
fn codec(tag: u8) -> Result<Codec> {
    match tag {
        0 => Ok(Codec::Raw),
        1 => Ok(Codec::Hole),
        2 => Ok(Codec::Zle),
        #[cfg(feature = "host-zstd")]
        3 => Ok(Codec::Zstd),
        _ => Err(Error::Unsupported),
    }
}
fn shape(h: &[u8; PREFIX], codec: Codec) -> Option<(usize, usize)> {
    let n = u32::from_le_bytes(h[16..20].try_into().unwrap()) as usize;
    let k = u32::from_le_bytes(h[20..24].try_into().unwrap()) as usize;
    crate::check_length(n).ok()?;
    match codec {
        Codec::Raw if k != n => return None,
        Codec::Hole if k != 0 => return None,
        Codec::Zle | Codec::Zstd if k == 0 || k > n - BLOCK => return None,
        _ => (),
    }
    Some((n, k))
}
fn payload(
    dev: &mut impl Device,
    h: &[u8; PREFIX],
    out: &mut [u8],
    scratch: &mut [u8],
) -> Result<Option<usize>> {
    let codec = codec(h[4])?;
    let Some((n, k)) = shape(h, codec) else {
        return Ok(None);
    };
    let slot = h[5];
    let dst = out.get_mut(..n).ok_or(Error::Scratch)?;
    let stored = if codec == Codec::Raw {
        &mut *dst
    } else {
        scratch.get_mut(..k).ok_or(Error::Scratch)?
    };
    if !checked_read(dev, slot, stored, &h[24..56])? {
        return Ok(None);
    }
    // Supported codecs were checked above. A malformed record cannot win.
    if codec != Codec::Raw && decode(codec, &scratch[..k], dst).is_err() {
        return Ok(None);
    }
    Ok(Some(n))
}
fn checked_read(dev: &mut impl Device, slot: u8, stored: &mut [u8], digest: &[u8]) -> Result<bool> {
    if !stored.is_empty() {
        dev.read(bank(slot), stored)?;
    }
    Ok(payload_hash(dev, stored)? == digest)
}
fn headers(dev: &mut impl Device, header: &mut [u8; BLOCK]) -> Result<[(u64, [u8; PREFIX]); 2]> {
    let mut candidates = [(0u64, [0u8; PREFIX]); 2];
    for (slot, candidate) in candidates.iter_mut().enumerate() {
        dev.read(slot as u64, header)?;
        if let Some(h) = prefix(slot, header)? {
            *candidate = (field(&h, 8), h);
        }
    }
    if candidates[0].0 < candidates[1].0 {
        candidates.swap(0, 1)
    }
    Ok(candidates)
}
/// Returns the newest intact record. An unsupported format is never treated
/// as corruption that could be bypassed by selecting a stale writable slot.
pub fn mount(
    dev: &mut impl Device,
    out: &mut [u8],
    scratch: &mut [u8],
    header: &mut [u8; BLOCK],
) -> Result<(Head, usize)> {
    let candidates = headers(dev, header)?;
    let mut read_only = dev.write_model() == WriteModel::SequentialRequired;
    for (generation, h) in candidates {
        if generation == 0 {
            continue;
        }
        let features = features(&h, &mut read_only)?;
        let Some(n) = payload(dev, &h, out, scratch)? else {
            continue;
        };
        let slot = h[5];
        return Ok((
            Head {
                generation,
                slot,
                features,
                read_only,
            },
            n,
        ));
    }
    Err(Error::Invalid)
}
