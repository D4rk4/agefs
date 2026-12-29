#![no_std]
//! Experimental record engine. No allocator, OS or global mutable state.
#[cfg(feature = "volume")]
extern crate alloc;
pub mod checkpoint;
pub mod integrity;
pub mod io;
#[cfg(feature = "volume")]
pub mod volume;
pub mod windows;
#[cfg(feature = "host-zstd")]
mod zstd;

pub const BLOCK: usize = 4096;
pub const MAX: usize = 65536;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Codec {
    Raw,
    Hole,
    Zle,
    Zstd,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Policy {
    Off,
    Zle,
    Zstd,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Invalid,
    Unsupported,
    ReadOnly,
    Scratch,
    Io,
    Exhausted,
    NotFound,
    Exists,
    NotDirectory,
    IsDirectory,
    NotEmpty,
    TooLarge,
    Corrupt,
    Busy,
}
pub type Result<T> = core::result::Result<T, Error>;

const fn table() -> [u32; 256] {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut v = i as u32;
        let mut k = 0;
        while k < 8 {
            v = (v >> 1) ^ ((v & 1).wrapping_neg() & 0x82f63b78);
            k += 1;
        }
        t[i] = v;
        i += 1;
    }
    t
}
static CRC: [u32; 256] = table();
/// Legacy AGE0 checksum for comparison only. AGE1 never uses this for integrity.
pub fn crc32c(data: &[u8]) -> u32 {
    crc_engine(data, true)
}
#[cfg(target_arch = "x86_64")]
fn has_crc() -> bool {
    use core::sync::atomic::{AtomicU8, Ordering::Relaxed};
    static MODE: AtomicU8 = AtomicU8::new(0);
    let mut mode = MODE.load(Relaxed);
    if mode == 0 {
        // SAFETY: CPUID leaf 1 is supported on x86-64. Rust 1.85 marks this unsafe.
        #[allow(unused_unsafe)]
        let leaf = unsafe { core::arch::x86_64::__cpuid(1) };
        // Zero means uninitialized. Cache 1 for software, 2 for SSE4.2.
        mode = 1 + u8::from(leaf.ecx & (1 << 20) != 0);
        MODE.store(mode, Relaxed);
    }
    mode == 2
}
fn crc_engine(data: &[u8], _accelerated: bool) -> u32 {
    let mut c = !0u32;
    #[cfg(target_arch = "x86_64")]
    let data = {
        if _accelerated && has_crc() {
            let words = data.chunks_exact(8);
            let tail = words.remainder();
            let mut sum = c as u64;
            for word in words {
                // SAFETY: CPUID SSE4.2 checked above. CRC32 uses only GPRs.
                unsafe {
                    core::arch::asm!("crc32 {sum}, {word}",sum=inout(reg) sum,
                    word=in(reg) u64::from_le_bytes(word.try_into().unwrap()),options(pure,nomem,nostack,preserves_flags));
                }
            }
            c = sum as u32;
            tail
        } else {
            data
        }
    };
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "crc",
        target_endian = "little"
    ))]
    let data = {
        let words = data.chunks_exact(8);
        let tail = words.remainder();
        for word in words {
            // SAFETY: compile-time target feature.
            c = unsafe {
                core::arch::aarch64::__crc32cd(c, u64::from_le_bytes(word.try_into().unwrap()))
            };
        }
        tail
    };
    for &b in data {
        c = (c >> 8) ^ CRC[((c as u8) ^ b) as usize];
    }
    !c
}
pub fn physical(n: usize) -> usize {
    n.div_ceil(BLOCK) * BLOCK
}

/// Input is a complete aligned logical record. Raw data is borrowed directly.
/// Scratch needs at most input.len() - BLOCK bytes.
pub fn encode<'a>(
    input: &'a [u8],
    policy: Policy,
    scratch: &'a mut [u8],
) -> Result<(Codec, &'a [u8])> {
    let n = input.len();
    check_length(n)?;
    match policy {
        Policy::Off => Ok((Codec::Raw, input)),
        Policy::Zle => compress(input, scratch, Codec::Zle, pack),
        #[cfg(feature = "host-zstd")]
        Policy::Zstd => compress(input, scratch, Codec::Zstd, zstd::pack),
        #[cfg(not(feature = "host-zstd"))]
        Policy::Zstd => compress(input, scratch, Codec::Zstd, |_, _| None),
    }
}
fn check_length(n: usize) -> Result<()> {
    if n == 0 || n > MAX || n % BLOCK != 0 {
        return Err(Error::Invalid);
    }
    Ok(())
}
fn compress<'a>(
    input: &'a [u8],
    scratch: &'a mut [u8],
    codec: Codec,
    encode: impl FnOnce(&[u8], &mut [u8]) -> Option<usize>,
) -> Result<(Codec, &'a [u8])> {
    let n = input.len();
    if input.iter().all(|&b| b == 0) {
        return Ok((Codec::Hole, &[]));
    }
    if n == BLOCK {
        return Ok((Codec::Raw, input));
    }
    #[cfg(not(feature = "host-zstd"))]
    if codec == Codec::Zstd {
        return Err(Error::Unsupported);
    }
    let dst = scratch.get_mut(..n - BLOCK).ok_or(Error::Scratch)?;
    let len = encode(input, dst);
    Ok(match len {
        Some(k) => (codec, &dst[..k]),
        None => (Codec::Raw, input),
    })
}

fn run_end(src: &[u8], mut i: usize, zeros: bool) -> usize {
    let end = (i + 128).min(src.len());

    if zeros {
        while i < end && src[i] == 0 {
            i += 1
        }
    } else {
        while i < end && !(src[i] == 0 && src.get(i + 1) == Some(&0)) {
            i += 1
        }
    }
    i
}

// High bit marks a zero run. Low seven bits store length minus one.
// Literal runs may contain isolated zeros to avoid token proliferation.
fn pack(src: &[u8], dst: &mut [u8]) -> Option<usize> {
    let (mut i, mut j) = (0, 0);
    while i < src.len() {
        let start = i;
        let zeros = src[i] == 0;
        i = run_end(src, i, zeros);
        let len = i - start;
        *dst.get_mut(j)? = (len - 1) as u8 | if zeros { 128 } else { 0 };
        j += 1;
        if !zeros {
            dst.get_mut(j..j + len)?.copy_from_slice(&src[start..i]);
            j += len;
        }
    }
    Some(j)
}

fn unpack(mut src: &[u8], out: &mut [u8]) -> Result<()> {
    let mut tail = out;
    while let Some((&token, rest)) = src.split_first() {
        let n = (token as usize & 127) + 1;
        let (head, next) = tail.split_at_mut_checked(n).ok_or(Error::Invalid)?;
        tail = next;
        if token & 128 != 0 {
            head.fill(0);
            src = rest
        } else {
            let (lit, next) = rest.split_at_checked(n).ok_or(Error::Invalid)?;
            head.copy_from_slice(lit);
            src = next
        }
    }
    if !tail.is_empty() {
        return Err(Error::Invalid);
    }

    Ok(())
}
pub fn decode(codec: Codec, src: &[u8], out: &mut [u8]) -> Result<()> {
    check_length(out.len())?;
    match codec {
        Codec::Raw if src.len() == out.len() => out.copy_from_slice(src),
        Codec::Hole if src.is_empty() => out.fill(0),
        Codec::Zle if src.len() <= out.len() - BLOCK => {
            return unpack(src, out);
        }
        Codec::Zstd if !src.is_empty() && src.len() <= out.len() - BLOCK => {
            #[cfg(feature = "host-zstd")]
            return zstd::unpack(src, out);
            #[cfg(not(feature = "host-zstd"))]
            return Err(Error::Unsupported);
        }
        _ => return Err(Error::Invalid),
    }
    Ok(())
}

/// Proposed Wyse 3040 defaults. Compression is explicitly selected by the caller.
pub mod wyse {
    use super::{Policy, BLOCK};
    pub const RANDOM: usize = BLOCK;
    pub const SEQUENTIAL: usize = 4 * BLOCK;
    pub const SCRATCH: usize = SEQUENTIAL - BLOCK;
    pub const DEFAULT: Policy = Policy::Off;
    pub const CACHE_LIMIT: usize = 8 * 1024 * 1024;
    pub const DIRTY_LIMIT: usize = 2 * 1024 * 1024;
}

#[cfg(test)]
#[path = "../tests/internal/codec.rs"]
mod codec_tests;
