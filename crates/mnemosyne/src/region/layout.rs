//! The provider supports powers of two through a segment. For a larger
//! alignment A, a segment-aligned base B has residue k*S modulo A, so the
//! distance to the next A boundary is at most A-S. Keep B for release.
//! For normal alignments the requested layout passes through unchanged.
use super::{Region, RegionError};
use core::{alloc::Layout, ptr::NonNull};
pub(super) use mnemosyne_arena::scratch::backing::{backing, start};

impl<T, const MIN_ALIGN: usize> Region<T, MIN_ALIGN> {
    const ALIGN: usize = if align_of::<T>() > MIN_ALIGN {
        align_of::<T>()
    } else {
        MIN_ALIGN
    };

    #[inline]
    pub(super) fn layout(len: usize) -> Result<Layout, RegionError> {
        Layout::array::<T>(len)
            .and_then(|layout| layout.align_to(MIN_ALIGN))
            .map_err(|_| RegionError::InvalidLayout)
    }

    #[inline]
    pub(crate) fn start(base: NonNull<u8>) -> *mut T {
        start(base, Self::ALIGN).cast()
    }
}
