//! Mapping-relative payload geometry shared by cache admission and initialization.

use mnemosyne_core::align::checked_align_up;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, SEGMENT_ALIGN};
use mnemosyne_core::types::Segment;

/// Whether the cached huge mapping behind `segment` can hold `size` bytes at
/// `alignment`.
///
/// `derive_large_or_huge_layout` reserves `SEGMENT_ALIGN` of rounding room for
/// a base address it cannot know yet. A cached mapping has its base, so what it
/// did not need for rounding is payload room. The prefix after rounding
/// takes exactly max(ALLOC_PAGE_BYTES, alignment) because the allowed
/// alignments divide SEGMENT_ALIGN. Since mappings have page-granular
/// lengths, rounding the fresh layout to a page still leaves at most
/// SEGMENT_ALIGN bytes of recoverable space. The pool uses that bound
/// to select buckets, then this predicate checks the actual endpoint.
///
/// # Safety
///
/// `segment` must be a live, initialized huge segment the caller owns.
#[inline]
pub(super) unsafe fn huge_segment_holds(
    segment: *mut Segment,
    size: usize,
    alignment: usize,
) -> bool {
    // SAFETY: per this function's contract the header is live and unaliased.
    let (raw_addr, mapping_size) = unsafe {
        (
            (*segment).raw_alloc_ptr.addr(),
            (*segment).huge_mapping_bytes.get(),
        )
    };
    payload_address(raw_addr, alignment)
        .and_then(|user_addr| user_addr.checked_add(size))
        .zip(raw_addr.checked_add(mapping_size))
        .is_some_and(|(payload_end, mapping_end)| payload_end <= mapping_end)
}

/// The payload address of a large/huge mapping at `raw_addr`: past the
/// `SEGMENT_ALIGN`-aligned header page, rounded up to `alignment`.
#[inline(always)]
pub(super) fn payload_address(raw_addr: usize, alignment: usize) -> Option<usize> {
    let aligned_addr = checked_align_up(raw_addr, SEGMENT_ALIGN)?;
    checked_align_up(aligned_addr.checked_add(ALLOC_PAGE_BYTES)?, alignment)
}
