//! Sub-segment per-page idle reset/decommit with contiguous-run coalescing.

use super::super::pool::HasSegmentPool;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, PAGES_PER_SEGMENT};
use mnemosyne_core::options::effective_minimal_purge_size;
use mnemosyne_core::quantity::BlockBytes;
use mnemosyne_core::types::{Page, Segment};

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

    let flush_run = |start: usize, end: usize, seg: *mut Segment| -> usize {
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
            }
        }
        count
    };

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
            reset_pages += flush_run(start, idx, segment);
        }
    }

    if let Some(start) = run_start {
        reset_pages += flush_run(start, PAGES_PER_SEGMENT, segment);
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
