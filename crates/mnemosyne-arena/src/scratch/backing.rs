//! The provider supports powers of two through a segment. For a larger
//! alignment A, a segment-aligned base B has residue k*S modulo A, so the
//! distance to the next A boundary is at most A-S. Keep B for release.
//! For normal alignments the requested layout passes through unchanged.
use core::{alloc::Layout, ptr::NonNull};
use mnemosyne_core::constants::SEGMENT_ALIGN;
/// Checked provider layout for a logical payload.
#[inline]
pub fn backing(requested: Layout) -> Option<Layout> {
    if requested.size() == 0 || requested.align() <= SEGMENT_ALIGN {
        return Some(requested);
    }
    let padding = requested.align() - SEGMENT_ALIGN;
    let bytes = requested.size().checked_add(padding)?;
    Layout::from_size_align(bytes, SEGMENT_ALIGN).ok()
}

/// Payload address within a backing allocation or its aligned empty base.
#[inline]
pub fn start(base: NonNull<u8>, alignment: usize) -> *mut u8 {
    let raw = base.as_ptr();
    if alignment > SEGMENT_ALIGN {
        // The empty layout's dangling base already meets alignment.
        raw.wrapping_add(raw.align_offset(alignment))
    } else {
        raw
    }
}
