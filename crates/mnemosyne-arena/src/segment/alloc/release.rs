//! Returning a segment: to the pool if it is retained, to the OS if not.
//!
//! The allocation side lives beside this in `mod.rs`. The split is by
//! direction — what hands memory out, and what takes it back — because the
//! pool-lifetime operations (`purge`, `reset`) belong with the taking-back
//! and nothing in the handing-out reads them.

use super::super::pool::HasSegmentPool;
use super::super::stats::SegmentRelease;
use super::{SEGMENT_MAPPING_SIZE, try_return_to_pool};
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, SEGMENT_SIZE};
use mnemosyne_core::types::Segment;

/// Reads the `next_free_segment` link of `segment` with Relaxed ordering.
///
/// SSOT for the 5-line `(*s).next_free_segment.load(Relaxed)` advancement
/// step that appears 3× across the purge and reset sweep loops.
///
/// # Safety
///
/// `segment` must be a valid, exclusively-owned `Segment` whose
/// `next_free_segment` field has been initialized.
#[inline(always)]
unsafe fn load_next_segment(segment: *mut Segment) -> *mut Segment {
    // SAFETY: caller guarantees a live, exclusively-owned segment.
    unsafe {
        (*segment)
            .next_free_segment
            .load(core::sync::atomic::Ordering::Relaxed)
    }
}

/// Returns a segment to the global pool.
///
/// # Monomorphization and ZST Static Routing
///
/// The backend parameter `B` acts as a Zero-Sized Type (ZST) policy marker. Calls
/// to this function are fully monomorphized by the compiler into direct machine-code
/// calls for the target backend, preserving the zero-cost abstraction invariant.
///
/// # Safety
///
/// This function is unsafe because it takes a raw pointer to a `Segment`. The caller must guarantee:
/// - The `segment` pointer must point to a valid, initialized `Segment` exclusively owned by the caller.
/// - The backend `B` must match the backend that allocated the segment.
#[inline]
pub unsafe fn deallocate_segment<B: HasSegmentPool>(segment: *mut Segment) {
    // SAFETY: Same ownership and backend contract.
    unsafe { deallocate_segment_counted::<B>(segment) };
}

/// Returns a segment to the pool and reports bytes unmapped immediately.
///
/// # Safety
///
/// Same requirements as [`deallocate_segment`].
#[inline]
pub unsafe fn deallocate_segment_counted<B: HasSegmentPool>(segment: *mut Segment) -> usize {
    // SAFETY: A non-null segment is exclusively owned by the caller.
    if segment.is_null() || unsafe { try_return_to_pool::<B>(segment) } {
        return 0;
    }

    // SAFETY: The pool declined the segment, so ownership remains here.
    if unsafe { Segment::arena_chunk_slot(segment) } > 0 {
        // SAFETY: slot belongs to `B`'s global reservation arena and is unmapped
        // only when `purge_empty_chunks` frees the full chunk.
        unsafe {
            B::pools()
                .reservation_arena
                .release_slot::<B>(segment, true)
        };
        return 0;
    }

    let unmapped_bytes = unsafe { segment_mapping_size(segment) };
    match unsafe { release_segment_mapping::<B>(segment) } {
        SegmentRelease::Released => unmapped_bytes,
        SegmentRelease::RetainedAfterFailure => {
            // SAFETY: Failed release leaves the segment live and exclusively
            // owned. Returning it to the pool transfers ownership.
            unsafe { B::global_segment_pool().push_unbounded(segment) };
            0
        }
    }
}

/// Returns the original OS mapping size for `segment` (`SEGMENT_SIZE` for
/// standalone pinned huge-OS-page segments, `SEGMENT_MAPPING_SIZE` otherwise).
///
/// # Safety
///
/// `segment` must be a live, initialized segment header.
#[inline]
unsafe fn segment_mapping_size(segment: *mut Segment) -> usize {
    // SAFETY: caller guarantees `segment` is live and initialized.
    unsafe {
        let raw_ptr = (*segment).raw_alloc_ptr;
        if Segment::is_pinned_huge_os_page(segment) && raw_ptr == segment.cast::<u8>() {
            SEGMENT_SIZE
        } else {
            SEGMENT_MAPPING_SIZE
        }
    }
}

/// Returns a segment to the global pool without ever waiting on another
/// thread's pool critical section.
///
/// [`deallocate_segment`] waits for the pool's lifetime lock for as long as its
/// holder needs. A destructor must not: the standard's rule is that destructors
/// do not block, and thread teardown stalling behind unrelated pool traffic is
/// exactly the failure that rule exists to prevent.
///
/// The disposal ladder is the blocking function's, with every wait bounded:
/// offer the segment to the retention cache; failing that — cap reached *or*
/// lock busy — hand the mapping back to the OS, which waits on the kernel
/// rather than on a peer thread; failing that, offer it once more. Returns
/// `false` only when all three decline, in which case the caller still owns
/// `segment` and must place it.
///
/// # Safety
///
/// As [`deallocate_segment`]: `segment` must be a valid, initialized `Segment`
/// exclusively owned by the caller, allocated by backend `B`. Ownership is
/// given up only when this returns `true`.
#[inline]
pub unsafe fn try_deallocate_segment<B: HasSegmentPool>(segment: *mut Segment) -> bool {
    if segment.is_null() {
        return true;
    }
    // SAFETY: `segment` is a valid, exclusively-owned `Segment` per this
    // function's contract, which is the pool's push contract.
    if unsafe { B::global_segment_pool().try_push_retained_without_waiting(segment) } {
        return true;
    }
    // SAFETY: slot belongs to `B`'s lock-free global reservation arena.
    if unsafe { Segment::arena_chunk_slot(segment) } > 0 {
        unsafe {
            B::pools()
                .reservation_arena
                .release_slot::<B>(segment, true)
        };
        return true;
    }
    // SAFETY: the pool declined, so `segment` is still exclusively owned here
    // and `B` is the backend that allocated it; releasing the mapping is the
    // same step `deallocate_segment` takes when the retention cap is reached.
    match unsafe { release_segment_mapping::<B>(segment) } {
        SegmentRelease::Released => true,
        SegmentRelease::RetainedAfterFailure => {
            // SAFETY: the backend declined to release `segment`, so it remains a
            // valid, initialized, exclusively-owned `Segment`.
            unsafe { B::global_segment_pool().try_push_retained_without_waiting(segment) }
        }
    }
}

/// Attempts to release one segment mapping to the backend.
///
/// Standalone mappings are unmapped immediately. Segments allocated from a
/// contiguous reservation arena (`Segment::arena_chunk_slot > 0`) are returned
/// to their chunk bitmap with backing reset and report
/// [`SegmentRelease::Released`]; the underlying chunk is unmapped only when all
/// slots are free during a purge/decay sweep.
///
/// # Monomorphization and ZST Static Routing
///
/// The backend parameter `B` acts as a Zero-Sized Type (ZST) policy marker. Calls
/// to this function are fully monomorphized by the compiler into direct machine-code
/// calls for the target backend, preserving the zero-cost abstraction invariant.
///
/// # Safety
///
/// This function is unsafe because it deallocates raw memory or resets and
/// releases a reservation-arena slot. The caller must guarantee:
/// - The `segment` pointer must be a valid, initialized `Segment` exclusively owned by the caller.
/// - The backend `B` must match the backend that allocated the segment.
#[inline]
pub unsafe fn release_segment_mapping<B: HasSegmentPool>(segment: *mut Segment) -> SegmentRelease {
    debug_assert!(
        !segment.is_null(),
        "release_segment_mapping received null segment"
    );
    // SAFETY: caller guarantees `segment` is live and initialized.
    if unsafe { Segment::arena_chunk_slot(segment) } > 0 {
        // SAFETY: slot belongs to `B`'s reservation arena and must be returned
        // to its chunk bitmap rather than unmapped directly.
        unsafe {
            B::pools()
                .reservation_arena
                .release_slot::<B>(segment, true)
        };
        return SegmentRelease::Released;
    }
    // SAFETY: segment is a valid allocated Segment. We extract raw_alloc_ptr
    // and deallocate the original OS mapping.
    let released = unsafe {
        let raw_ptr = (*segment).raw_alloc_ptr;
        let mapping_size = segment_mapping_size(segment);
        crate::mapping::unmap::<B>(raw_ptr, mapping_size)
    };

    if released {
        SegmentRelease::Released
    } else {
        SegmentRelease::RetainedAfterFailure
    }
}

/// Purges the global segment pool for the given backend.
///
/// # Safety
///
/// The caller must ensure that no threads are concurrently mutating the segment pool
/// or accessing purged segment memory.
pub unsafe fn purge_segment_pool<B: HasSegmentPool>() {
    // `purge_segment_pool_with_warm(0)` is identical to this function:
    // when `warm_threshold = 0`, the retention branch (`kept < 0`) is never
    // taken, so every retained segment is released unconditionally — the same
    // outcome as the previous hand-rolled body. Delegating here eliminates
    // ~70 lines of duplicated logic and makes the relationship between the
    // two public entry points explicit.
    //
    // SAFETY: forwarded unchanged — same contract as this function.
    unsafe { purge_segment_pool_with_warm::<B>(0) }
}

/// Like [`purge_segment_pool`] but retains up to `warm_threshold` committed
/// segments in the pool after the sweep.
///
/// Segments above the threshold are released to the OS as normal. Retained
/// segments stay committed so the next burst of allocations skips the
/// `VirtualAlloc`/`mmap` round-trip.
///
/// Pass `warm_threshold = 0` for identical behaviour to `purge_segment_pool`.
///
/// # Safety
///
/// Same contract as `purge_segment_pool`.
pub unsafe fn purge_segment_pool_with_warm<B: HasSegmentPool>(warm_threshold: usize) {
    // SAFETY: Same pool and backend contract.
    unsafe { purge_segment_pool_impl::<B>(warm_threshold, false) };
}

/// Purges retained mappings beyond `warm_threshold` and reports bytes
/// successfully unmapped by this sweep.
///
/// # Safety
///
/// Same requirements as [`purge_segment_pool`].
pub unsafe fn purge_segment_pool_with_warm_counted<B: HasSegmentPool>(
    warm_threshold: usize,
) -> usize {
    // SAFETY: Same pool and backend contract.
    unsafe { purge_segment_pool_impl::<B>(warm_threshold, false) }
}

/// Performs a two-tier decay sweep over the global pools for `B`.
///
/// Retains up to `warm_threshold` free segments in the pool while releasing
/// their physical backing via [`mnemosyne_core::MemoryBackend::page_reset`]
/// (when `B::SUPPORTS_PAGE_RESET` is `true`), keeping their virtual mappings
/// warm without pinning resident memory. Segments beyond `warm_threshold` and
/// all cached huge blocks are unmapped back to the OS.
///
/// Returns the total bytes unmapped from standard segments and huge blocks.
///
/// # Safety
///
/// Same requirements as [`purge_segment_pool`] and [`reset_segment_pool`].
pub unsafe fn decay_two_tier_segment_pool<B: HasSegmentPool>(warm_threshold: usize) -> usize {
    // SAFETY: Same pool and backend contract.
    unsafe { purge_segment_pool_impl::<B>(warm_threshold, true) }
}

/// Purges retained mappings and reports bytes successfully unmapped by this sweep.
///
/// # Safety
///
/// Same requirements as [`purge_segment_pool`].
pub unsafe fn purge_segment_pool_counted<B: HasSegmentPool>() -> usize {
    // SAFETY: Same pool and backend contract.
    unsafe { purge_segment_pool_impl::<B>(0, false) }
}

struct SegmentChain {
    head: *mut Segment,
    tail: *mut Segment,
    len: usize,
}

impl SegmentChain {
    const fn new() -> Self {
        Self {
            head: core::ptr::null_mut(),
            tail: core::ptr::null_mut(),
            len: 0,
        }
    }

    #[inline]
    unsafe fn push_front(&mut self, segment: *mut Segment) {
        // SAFETY: `segment` is exclusively owned by the sweep pass.
        unsafe {
            (*segment)
                .next_free_segment
                .store(self.head, core::sync::atomic::Ordering::Relaxed);
        }
        self.head = segment;
        if self.tail.is_null() {
            self.tail = segment;
        }
        self.len += 1;
    }
}

unsafe fn reset_pool_segment<B: HasSegmentPool>(segment: *mut Segment) -> bool {
    // SAFETY: `segment` is exclusively owned by this sweep pass and unused;
    // resetting `[segment + ALLOC_PAGE_BYTES, segment + SEGMENT_SIZE)` drops
    // only user pages while keeping the page-0 header intact.
    let reset_ptr = unsafe { segment.cast::<u8>().add(ALLOC_PAGE_BYTES) };
    let reset_size = SEGMENT_SIZE - ALLOC_PAGE_BYTES;
    let effective_min = mnemosyne_core::options::effective_minimal_purge_size();

    let (applied, zeroed) = if B::SUPPORTS_ZEROING_RESET && reset_size >= effective_min {
        // SAFETY: exclusive unused user-page range.
        (unsafe { B::page_zero_reset(reset_ptr, reset_size) }, true)
    } else if B::SUPPORTS_DECOMMIT && B::DECOMMIT_ZEROES_ON_RECOMMIT {
        // SAFETY: exclusive unused user-page range; zeroed bit waits for commit.
        (unsafe { B::decommit(reset_ptr, reset_size) }, false)
    } else if B::SUPPORTS_PAGE_RESET {
        // SAFETY: exclusive unused user-page range; non-zeroing reset clears zeroed bit.
        (unsafe { B::page_reset(reset_ptr, reset_size) }, false)
    } else {
        (false, false)
    };

    if applied {
        // SAFETY: `segment` is exclusively owned by this sweep pass.
        unsafe {
            (*segment).page_reset_mask = !1_u32;
            (*segment).page_zeroed_mask = if zeroed { !1_u32 } else { 0 };
        }
    }
    applied
}

unsafe fn purge_segment_pool_impl<B: HasSegmentPool>(
    warm_threshold: usize,
    reset_warm: bool,
) -> usize {
    let pool = B::global_segment_pool();
    let mut purged_standalone = 0usize;
    let mut purged_arena_slots = 0usize;
    let mut kept = 0usize;
    let mut reset_count = 0usize;
    let mut active_nodes = pool.non_empty_nodes_mask();
    while active_nodes != 0 {
        let node_idx = active_nodes.trailing_zeros() as usize;
        active_nodes &= active_nodes - 1;
        let (mut head, _count) = pool.take_all_node(node_idx);
        let mut repush = SegmentChain::new();
        while !head.is_null() {
            let segment = head;
            // SAFETY: segment is exclusively owned by this sweep.
            head = unsafe { load_next_segment(segment) };
            // Pinned huge-OS-page segments opt out of purging and resetting and
            // do not consume normal warm-retention slots.
            // SAFETY: `segment` is exclusively owned by this sweep.
            if unsafe { Segment::is_pinned_huge_os_page(segment) } {
                // SAFETY: segment is exclusively owned; linked into `repush`.
                unsafe { repush.push_front(segment) };
                continue;
            }
            if kept < warm_threshold {
                if reset_warm && unsafe { reset_pool_segment::<B>(segment) } {
                    reset_count += 1;
                }
                // SAFETY: segment is exclusively owned; linked into `repush`
                // and returned in one lock acquisition below.
                unsafe { repush.push_front(segment) };
                kept += 1;
                continue;
            }
            // SAFETY: segment is exclusively owned by this sweep.
            if unsafe { Segment::arena_chunk_slot(segment) } > 0 {
                // SAFETY: return slot to reservation arena without an eager
                // reset syscall; empty chunks are unmapped immediately below
                // and remaining free slots are reset by `purge_free_pages`.
                unsafe {
                    B::pools()
                        .reservation_arena
                        .release_slot::<B>(segment, false);
                }
                purged_arena_slots += 1;
                continue;
            }
            match unsafe { release_segment_mapping::<B>(segment) } {
                SegmentRelease::Released => purged_standalone += 1,
                SegmentRelease::RetainedAfterFailure => {
                    // SAFETY: the backend declined to release `segment`, so it
                    // and the remainder of the detached chain stay exclusively
                    // owned by this sweep and are re-spliced in one lock.
                    unsafe { repush.push_front(segment) };
                    while !head.is_null() {
                        let s = head;
                        // SAFETY: `s` is the next node in the detached chain.
                        head = unsafe { load_next_segment(s) };
                        // SAFETY: `s` is exclusively owned by this sweep pass.
                        unsafe { repush.push_front(s) };
                    }
                    break;
                }
            }
        }
        if repush.len > 0 {
            // SAFETY: `repush` is a valid, exclusively-owned chain of `repush.len`
            // segments linked via `next_free_segment`.
            unsafe { pool.push_chain_to_node(node_idx, repush.head, repush.tail, repush.len) };
        }
    }
    if reset_count > 0 {
        pool.record_reset(reset_count);
    }
    // `purged_segments` counts pool evictions (standalone unmaps plus arena
    // slots returned to their chunk bitmap), while returned bytes reflect only
    // mappings actually unmapped below.
    pool.record_purge(purged_standalone + purged_arena_slots);
    // SAFETY: `repush` already returned any warm-retained segments to the pool,
    // so chunks holding warm segments remain non-empty while completely empty
    // chunks are unmapped; `purge_free_pages` then resets free slots in any
    // remaining partially-live chunks.
    let arena_bytes = unsafe { B::pools().reservation_arena.purge_empty_chunks::<B>() };
    let _ = unsafe { B::pools().reservation_arena.purge_free_pages::<B>() };
    // SAFETY: Releases all cached huge blocks back to the OS.
    let huge_bytes = unsafe { B::global_huge_pool().purge_counted::<B>() };
    purged_standalone
        .saturating_mul(SEGMENT_MAPPING_SIZE)
        .saturating_add(huge_bytes)
        .saturating_add(arena_bytes)
}

/// Drops the physical backing of every retained free segment without
/// removing them from the cache.
///
/// Detaches each active node's retained chain in one lifetime-locked `take_all`
/// swap, asks the backend to reset the physical pages of each detached
/// segment's mapping, and re-splices the segments back onto the pool in one
/// lock acquisition so they remain available for reuse. The address ranges stay
/// owned by the allocator; only the OS-visible RSS is released.
///
/// Used as a lighter-weight RSS-reduction knob than `purge_segment_pool`
/// for callers that want to keep the segment cache warm but reduce
/// resident set size on idle periods.
///
/// # Safety
///
/// This function is unsafe because it resets pages in active mappings. The caller
/// must guarantee that all segments in the pool are currently unused and valid
/// initialized mappings, and that no concurrent allocations are attempting to
/// read/write the pages of the segments while they are being reset.
pub unsafe fn reset_segment_pool<B: HasSegmentPool>() {
    if !B::SUPPORTS_PAGE_RESET && !B::SUPPORTS_ZEROING_RESET && !B::SUPPORTS_DECOMMIT {
        B::global_segment_pool().record_reset(0);
        return;
    }

    let pool = B::global_segment_pool();
    // Detach each active node's chain in one lifetime-locked `take_all` swap,
    // reset each segment's user pages, and re-splice the whole chain back in
    // one lock acquisition (segments stay owned by the allocator; only RSS drops).
    let mut reset_count = 0usize;
    let mut active_nodes = pool.non_empty_nodes_mask();
    while active_nodes != 0 {
        let node_idx = active_nodes.trailing_zeros() as usize;
        active_nodes &= active_nodes - 1;
        let (mut head, _count) = pool.take_all_node(node_idx);
        let mut repush = SegmentChain::new();
        while !head.is_null() {
            let segment = head;
            // SAFETY: segment is exclusively owned by this sweep.
            head = unsafe { load_next_segment(segment) };
            // SAFETY: `segment` is exclusively owned by this sweep.
            if !unsafe { Segment::is_pinned_huge_os_page(segment) }
                && unsafe { reset_pool_segment::<B>(segment) }
            {
                reset_count += 1;
            }
            // SAFETY: `segment` is exclusively owned by this sweep.
            unsafe { repush.push_front(segment) };
        }
        if repush.len > 0 {
            // SAFETY: `repush` is a valid, exclusively-owned chain of `repush.len`
            // segments linked via `next_free_segment`.
            unsafe { pool.push_chain_to_node(node_idx, repush.head, repush.tail, repush.len) };
        }
    }
    // One reset "call" per invocation, with the total reset count.
    pool.record_reset(reset_count);
}
