//! Sub-segment per-page idle reset/decommit with contiguous-run coalescing.

use super::super::pool::HasSegmentPool;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, PAGES_PER_SEGMENT};
use mnemosyne_core::options::effective_minimal_purge_size;
use mnemosyne_core::quantity::BlockBytes;
use mnemosyne_core::types::{Page, Segment};

#[inline]
unsafe fn flush_page_run<B: HasSegmentPool>(
    start: usize,
    end: usize,
    seg: *mut Segment,
    force_zeroing: bool,
    effective_min: usize,
) -> usize {
    let count = end - start;
    if count == 0 {
        return 0;
    }
    let run_bytes = count * ALLOC_PAGE_BYTES;
    let run_mask = page_range_mask(start, end);
    // SAFETY: `seg` is live and `start` is in `1..PAGES_PER_SEGMENT`.
    let run_ptr = unsafe { Page::page_start_in_segment(seg, start) };

    let (applied, zeroed) =
        if B::SUPPORTS_ZEROING_RESET && (force_zeroing || run_bytes >= effective_min) {
            // SAFETY: `[run_ptr, run_ptr + run_bytes)` covers exclusively owned
            // empty user pages inside `seg`.
            (unsafe { B::page_zero_reset(run_ptr, run_bytes) }, true)
        } else if B::SUPPORTS_DECOMMIT && B::DECOMMIT_ZEROES_ON_RECOMMIT {
            // SAFETY: same empty user-page range; `page_zeroed_mask` stays clear
            // until `B::commit` runs on page reactivation.
            (unsafe { B::decommit(run_ptr, run_bytes) }, false)
        } else if B::SUPPORTS_PAGE_RESET {
            // SAFETY: same empty user-page range; non-zeroing reset must clear
            // `page_zeroed_mask`.
            (unsafe { B::page_reset(run_ptr, run_bytes) }, false)
        } else {
            (false, false)
        };

    if !applied {
        return 0;
    }

    // SAFETY: `seg` is exclusively controlled; every page index in
    // `start..end` lies in `1..PAGES_PER_SEGMENT` and has zero live blocks.
    unsafe {
        (*seg).page_reset_mask |= run_mask;
        (*seg).page_occupied_mask &= !run_mask;
        if zeroed {
            (*seg).page_zeroed_mask |= run_mask;
        } else {
            (*seg).page_zeroed_mask &= !run_mask;
        }
        for idx in start..end {
            let page = Page::page_in_segment(seg, idx);
            (*page).free = None;
            (*page).secondary_free = None;
            (*page).initialized_blocks = 0;
            (*page).block_size = BlockBytes::ZERO;
            (*page).page_span = 0;
        }
    }
    count
}

/// Resets or decommits a contiguous run `[start_page, start_page + span_pages)`
/// of empty user pages inside `segment` in a single backend call.
///
/// Returns `true` if the backend applied the reset/decommit and masks were
/// updated, or `false` if skipped (null segment, out-of-range span, pinned huge
/// OS page, or unsupported backend) or rejected by the backend.
///
/// # Safety
///
/// `segment` must be live and initialized, and every page in
/// `start_page..start_page + span_pages` must be empty and exclusively
/// controlled by the caller.
pub unsafe fn reset_page_run_in_segment<B: HasSegmentPool>(
    segment: *mut Segment,
    start_page: usize,
    span_pages: usize,
    force_zeroing: bool,
) -> bool {
    if segment.is_null()
        || start_page == 0
        || span_pages == 0
        || start_page
            .checked_add(span_pages)
            .is_none_or(|end| end > PAGES_PER_SEGMENT)
    {
        return false;
    }
    // SAFETY: caller guarantees `segment` is live and exclusively controlled.
    if unsafe { Segment::is_pinned_huge_os_page(segment) } {
        return false;
    }
    if !B::SUPPORTS_PAGE_RESET && !B::SUPPORTS_ZEROING_RESET && !B::SUPPORTS_DECOMMIT {
        return false;
    }
    let effective_min = effective_minimal_purge_size();
    // SAFETY: forwarded from caller contract; range checked above.
    unsafe {
        flush_page_run::<B>(
            start_page,
            start_page + span_pages,
            segment,
            force_zeroing,
            effective_min,
        ) == span_pages
    }
}

/// Resets or decommits eligible empty 64 KiB user pages inside `segment`,
/// coalescing contiguous runs into single backend syscalls.
///
/// Returns `0` immediately when `segment` is backed by a pinned huge OS page.
/// When `only_page_mask` is `Some(mask)`, only user pages whose bit is set in
/// `mask` are inspected; otherwise all user pages `1..PAGES_PER_SEGMENT` are
/// inspected (for example, when sweeping partially-live orphan segments).
///
/// # Safety
///
/// `segment` must be a live, initialized segment exclusively controlled by the
/// caller for the duration of the sweep (no concurrent owner mutations or
/// allocations from the candidate empty pages).
pub unsafe fn reset_empty_pages_in_segment<B: HasSegmentPool>(
    segment: *mut Segment,
    only_page_mask: Option<u32>,
    force_zeroing: bool,
) -> usize {
    if segment.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `segment` is live and exclusively controlled.
    if unsafe { Segment::is_pinned_huge_os_page(segment) } {
        return 0;
    }
    if !B::SUPPORTS_PAGE_RESET && !B::SUPPORTS_ZEROING_RESET && !B::SUPPORTS_DECOMMIT {
        return 0;
    }

    let filter = only_page_mask.unwrap_or(!1_u32) & !1_u32;
    if filter == 0 {
        return 0;
    }

    // SAFETY: caller guarantees exclusive control of `segment`.
    let already_reset = unsafe { (*segment).page_reset_mask };
    let mut reset_pages = 0usize;
    let mut run_start: Option<usize> = None;
    let effective_min = effective_minimal_purge_size();

    for idx in 1..PAGES_PER_SEGMENT {
        let bit = 1_u32 << idx;
        let eligible = if (filter & bit) != 0 && (already_reset & bit) == 0 {
            // SAFETY: `segment` is exclusively controlled and `idx` is in
            // `1..PAGES_PER_SEGMENT`.
            let page = unsafe { Page::page_in_segment(segment, idx) };
            // SAFETY: `page` is live initialized metadata inside `segment`.
            unsafe {
                (*page).alloc_count == 0
                    && (*page).thread_free.is_empty()
                    && ((*page).initialized_blocks > 0 || !(*page).block_size.is_zero())
            }
        } else {
            false
        };

        if eligible {
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else if let Some(start) = run_start.take() {
            // SAFETY: `start..idx` contains only verified empty user pages.
            reset_pages +=
                unsafe { flush_page_run::<B>(start, idx, segment, force_zeroing, effective_min) };
        }
    }

    if let Some(start) = run_start {
        // SAFETY: `start..PAGES_PER_SEGMENT` contains only verified empty user pages.
        reset_pages += unsafe {
            flush_page_run::<B>(
                start,
                PAGES_PER_SEGMENT,
                segment,
                force_zeroing,
                effective_min,
            )
        };
    }

    reset_pages
}

#[inline]
const fn page_range_mask(start: usize, end: usize) -> u32 {
    let mut mask = 0_u32;
    let mut i = start;
    while i < end {
        mask |= 1_u32 << i;
        i += 1;
    }
    mask
}
