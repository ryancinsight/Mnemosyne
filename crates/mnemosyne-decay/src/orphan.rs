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

/// Drains both encryption-mode partitions of the orphan pool for backend `B`.
///
/// Pops every segment from both the unencrypted (`false`) and encrypted
/// (`true`) orphan partitions, reclaims cross-thread frees into each page's
/// local list, and either returns the segment to the OS (if empty) or
/// re-enqueues it in its matching orphan partition (if live allocations
/// remain).
pub(super) fn drain_orphan_pool<B: HasSegmentPool>() -> usize {
    drain_orphan_partition::<B>(false).saturating_add(drain_orphan_partition::<B>(true))
}

fn drain_orphan_partition<B: HasSegmentPool>(encrypted_partition: bool) -> usize {
    let mut released_bytes = 0usize;
    let pool = B::global_orphan_pool_for(encrypted_partition);
    if pool.retained_count() == 0 {
        return 0;
    }
    let mut retained_head = [core::ptr::null_mut::<Segment>(); 2];
    let mut retained_tail = [core::ptr::null_mut::<Segment>(); 2];
    let mut retained_len = [0usize; 2];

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
            // Live allocations remain — link into the local retain chain keyed
            // by the segment's recorded encryption mode so any misfiled orphan
            // self-heals into its matching partition.
            let bucket = usize::from(dynamic_encrypted);
            // SAFETY: `segment` is exclusively owned; `store` links it into
            // the private retain chain for a single batch re-push below.
            unsafe {
                (*segment)
                    .next_free_segment
                    .store(retained_head[bucket], Ordering::Relaxed);
            }
            if retained_tail[bucket].is_null() {
                retained_tail[bucket] = segment;
            }
            retained_head[bucket] = segment;
            retained_len[bucket] += 1;
        }
    }

    // Re-enqueue retained live orphans in a single lock acquisition per mode.
    for encrypted in [false, true] {
        let bucket = usize::from(encrypted);
        if !retained_head[bucket].is_null() {
            // SAFETY: `retained_head..=retained_tail` is a private
            // null-terminated chain of `retained_len` exclusively-owned
            // segments matching `encrypted`.
            unsafe {
                B::global_orphan_pool_for(encrypted).push_chain_unbounded(
                    retained_head[bucket],
                    retained_tail[bucket],
                    retained_len[bucket],
                );
            }
        }
    }
    released_bytes
}
