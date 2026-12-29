//! Unkeyed BLAKE3-256 integrity. No secret or externally trusted root is involved.
//! The wire digest is independent of CPU, accelerator and firmware.
pub type Digest = [u8; 32];

/// Universal fallback, also the oracle for other implementations.
pub fn portable(input: &[u8]) -> Digest {
    let mut hasher = blake3_reference::Hasher::new();
    hasher.update(input);
    let mut digest = [0; 32];
    hasher.finalize(&mut digest);
    digest
}

#[cfg(any(not(feature = "host-blake3"), target_os = "uefi", target_os = "none"))]
pub use portable as hash;

#[cfg(all(
    feature = "host-blake3",
    not(any(target_os = "uefi", target_os = "none"))
))]
pub use native::hash;

#[cfg(all(
    feature = "host-blake3",
    not(any(target_os = "uefi", target_os = "none"))
))]
mod native {
    use super::Digest;
    use core::mem::MaybeUninit;

    // ABI from BLAKE3 1.x c/blake3.h. Keep the opaque context local to each call.
    #[repr(C)]
    struct Chunk {
        cv: [u32; 8],
        counter: u64,
        buf: [u8; 64],
        buf_len: u8,
        blocks: u8,
        flags: u8,
    }
    #[repr(C)]
    struct Hasher {
        key: [u32; 8],
        chunk: Chunk,
        stack_len: u8,
        stack: [u8; 55 * 32],
    }
    #[link(name = "blake3")]
    unsafe extern "C" {
        fn blake3_hasher_init(h: *mut Hasher);
        fn blake3_hasher_update(h: *mut Hasher, data: *const u8, len: usize);
        fn blake3_hasher_finalize(h: *const Hasher, out: *mut u8, len: usize);
    }

    /// Optimized system library for host experiments. Never linked in firmware.
    pub fn hash(input: &[u8]) -> Digest {
        let mut ctx = MaybeUninit::<Hasher>::uninit();
        let mut digest = [0; 32];
        // SAFETY: context has the C layout and alignment required by libblake3 1.x.
        // Init precedes use. No Rust reference to partially initialized storage
        // is formed. Neither buffer escapes the synchronous calls.
        unsafe {
            blake3_hasher_init(ctx.as_mut_ptr());
            blake3_hasher_update(ctx.as_mut_ptr(), input.as_ptr(), input.len());
            blake3_hasher_finalize(ctx.as_ptr(), digest.as_mut_ptr(), digest.len());
        }
        digest
    }
}
