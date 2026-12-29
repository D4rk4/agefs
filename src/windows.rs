//! Host-independent Windows namespace primitives. No path parsing here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileId {
    pub index: u64,
    pub incarnation: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Open {
    pub access: u8,
    pub share: u8,
}
pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
pub const DELETE: u8 = 4;
impl Open {
    /// Input is the desired NT access mask after generic rights expansion.
    /// Attribute-only and security-only handles do not join share accounting.
    pub fn from_nt(rights: u32, share: u8) -> Self {
        const READ_OR_EXECUTE: u32 = 0x21;
        const WRITE_OR_APPEND: u32 = 0x06;
        const DELETE_OBJECT: u32 = 0x0001_0000;
        let mut access = 0;
        for (mask, class) in [
            (READ_OR_EXECUTE, READ),
            (WRITE_OR_APPEND, WRITE),
            (DELETE_OBJECT, DELETE),
        ] {
            if rights & mask != 0 {
                access |= class;
            }
        }
        Self {
            access,
            share: share & (READ | WRITE | DELETE),
        }
    }
    /// Reduced access classes after mapping NT desired access. Check every open.
    pub fn compatible(self, other: Self) -> bool {
        self.access == 0
            || other.access == 0
            || (self.access & !other.share == 0 && other.access & !self.share == 0)
    }
}
/// Compare single UTF-16 components using a versioned volume upcase table.
pub fn compare(
    a: &[u16],
    b: &[u16],
    upcase: &[u16; 65536],
    sensitive: bool,
) -> core::cmp::Ordering {
    if sensitive {
        a.cmp(b)
    } else {
        let fold = |&v: &u16| upcase[v as usize];
        a.iter().map(fold).cmp(b.iter().map(fold))
    }
}

#[cfg(feature = "volume")]
mod session;
#[cfg(feature = "volume")]
pub use session::{Disposition, Fault, Session};
