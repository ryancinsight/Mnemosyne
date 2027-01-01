//! The provider supports powers of two through a segment. For a larger
//! alignment A, a segment-aligned base B has residue k*S modulo A, so the
//! distance to the next A boundary is at most A-S. Keep B for release.
//! For normal alignments the requested layout passes through unchanged.
use super::{Region, RegionError};
use core::{alloc::Layout, ptr::NonNull};
use mnemosyne_core::constants::SEGMENT_ALIGN;

impl<T, const MIN_ALIGN: usize> Region<T, MIN_ALIGN> {
    const ALIGN: usize = if align_of::<T>() > MIN_ALIGN {
        align_of::<T>()
    } else {
        MIN_ALIGN
    };

    #[inline]
    pub(super) fn layout(len: usize) -> Result<Layout, RegionError> {
        let requested = Layout::array::<T>(len)
            .and_then(|layout| layout.align_to(MIN_ALIGN))
            .map_err(|_| RegionError::InvalidLayout)?;
        if requested.size() == 0 || Self::ALIGN <= SEGMENT_ALIGN {
            return Ok(requested);
        }
        let padding = Self::ALIGN - SEGMENT_ALIGN;
        let bytes = requested
            .size()
            .checked_add(padding)
            .ok_or(RegionError::InvalidLayout)?;
        Layout::from_size_align(bytes, SEGMENT_ALIGN).map_err(|_| RegionError::InvalidLayout)
    }

    #[inline]
    pub(crate) fn start(base: NonNull<u8>) -> *mut T {
        let raw = base.as_ptr();
        if Self::ALIGN > SEGMENT_ALIGN {
            // The empty layout's dangling base already meets ALIGN.
            raw.wrapping_add(raw.align_offset(Self::ALIGN)).cast()
        } else {
            raw.cast()
        }
    }
}
