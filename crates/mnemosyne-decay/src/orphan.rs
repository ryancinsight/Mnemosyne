//! Per-backend orphan-pool draining logic.
//!
//! When a thread allocator is destroyed before all its segments are freed (e.g.
//! a crash or early exit), the live segments land in the global orphan pool.
//! This module drains those pools: it reclaims cross-thread frees back into
//! each page's local list, and deallocates any segment that becomes fully
//! empty. Segments that still carry live allocations are re-enqueued in the
//! orphan pool for the next decay step.

use core::sync::atomic::Ordering;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::types::{OccupiedPageBits, Page, Segment};

/// Summary returned by [`drain_orphan_pool_detailed`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct OrphanDrainResult {
    pub(super) released_bytes: usize,
    pub(super) reset_pages: usize,
}

/// Drains the orphan pool for backend `B`, returning both unmapped bytes and
/// empty pages reset inside partially-live orphan segments.
pub(super) fn drain_orphan_pool_detailed<B: HasSegmentPool>() -> OrphanDrainResult {
    let mut released_bytes = 0usize;
    let mut reset_pages = 0usize;
    let pool = B::global_orphan_pool();
    if pool.retained_count() == 0 {
        return OrphanDrainResult::default();
    }
    let mut retained_head = core::ptr::null_mut::<Segment>();
    let mut retained_tail = core::ptr::null_mut::<Segment>();
    let mut retained_len = 0usize;

    while let Some(segment) = pool.pop() {
        // SAFETY: segment was exclusively obtained by popping from the pool.
        let dynamic_encrypted = unsafe { (*segment).free_list_encrypted };
        let mut total_allocations = 0;

        // SAFETY: `OccupiedPageBits` skips bit 0; each `i` indexes a valid page.
        for i in OccupiedPageBits::new(unsafe { (*segment).page_occupied_mask }) {
            // Address pages through the segment pointer, not a `&mut Page`,
            // because reclaim reads the segment header for the free-list cookie
            // and a page borrow held across that access carries a different
            // provenance root.
            // SAFETY: `segment` is exclusively owned; `i` is a valid index.
            let page = unsafe { &raw mut (*segment).pages[i] };
            unsafe {
                let randomized = (*page).secondary_free.is_some();
                Page::reclaim_thread_free_if_present_in_segment_with_randomized(
                    segment,
                    i,
                    dynamic_encrypted,
                    randomized,
                );
            }
            // SAFETY: `page` is inside the exclusively-owned segment's pages array.
            total_allocations += unsafe { (*page).alloc_count };
        }

        if total_allocations == 0 {
            // All pages are empty — return the segment mapping to the OS.
            // SAFETY: `segment` is exclusively owned and all its pages are empty.
            unsafe {
                Segment::clear_ownership(segment);
                (*segment).next_owned_segment = core::ptr::null_mut();
                (*segment).prev_owned_segment = core::ptr::null_mut();
                released_bytes = released_bytes
                    .saturating_add(mnemosyne_arena::deallocate_segment_counted::<B>(segment));
            }
        } else {
            // Partially-live orphan: reset idle empty 64 KiB pages so one
            // surviving block does not pin up to 30 empty pages resident.
            // SAFETY: `segment` was popped exclusively from the orphan pool.
            reset_pages = reset_pages.saturating_add(unsafe {
                mnemosyne_arena::reset_empty_pages_in_segment::<B>(segment, None, false)
            });
            // Live allocations remain — link into the local retain chain.
            // SAFETY: `segment` is exclusively owned; `store` links it into
            // the private retain chain for a single batch re-push below.
            unsafe {
                (*segment)
                    .next_free_segment
                    .store(retained_head, Ordering::Relaxed);
            }
            if retained_tail.is_null() {
                retained_tail = segment;
            }
            retained_head = segment;
            retained_len += 1;
        }
    }

    // Re-enqueue all retained live orphans in a single lock acquisition.
    if !retained_head.is_null() {
        // SAFETY: `retained_head..=retained_tail` is a private null-terminated
        // chain of exactly `retained_len` exclusively-owned segments.
        unsafe {
            pool.push_chain_unbounded(retained_head, retained_tail, retained_len);
        }
    }
    OrphanDrainResult {
        released_bytes,
        reset_pages,
    }
}
