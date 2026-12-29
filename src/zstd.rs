//! Host adapter only. Uses one independent dictionary-free frame per record.
use super::{Error, Result};
#[link(name = "zstd")]
unsafe extern "C" {
    fn ZSTD_compress(d: *mut u8, cap: usize, s: *const u8, n: usize, level: i32) -> usize;
    fn ZSTD_decompress(d: *mut u8, cap: usize, s: *const u8, n: usize) -> usize;
    fn ZSTD_findFrameCompressedSize(s: *const u8, n: usize) -> usize;
}
pub fn pack(src: &[u8], dst: &mut [u8]) -> Option<usize> {
    // SAFETY: disjoint slices remain valid for the call. Errors exceed capacity.
    let n = unsafe { ZSTD_compress(dst.as_mut_ptr(), dst.len(), src.as_ptr(), src.len(), 1) };
    (n <= dst.len()).then_some(n)
}
pub fn unpack(src: &[u8], dst: &mut [u8]) -> Result<()> {
    // SAFETY: both calls are bounded by the supplied slice lengths.
    unsafe {
        if ZSTD_findFrameCompressedSize(src.as_ptr(), src.len()) != src.len()
            || ZSTD_decompress(dst.as_mut_ptr(), dst.len(), src.as_ptr(), src.len()) != dst.len()
        {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}
