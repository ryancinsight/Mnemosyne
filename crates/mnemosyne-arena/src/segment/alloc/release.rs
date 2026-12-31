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
    match unsafe { release_segment_mapping::<B>(segment) } {
        SegmentRelease::Released => SEGMENT_MAPPING_SIZE,
        SegmentRelease::RetainedAfterFailure => {
            // SAFETY: Failed release leaves the segment live and exclusively
            // owned. Returning it to the pool transfers ownership.
            unsafe { B::global_segment_pool().push_unbounded(segment) };
            0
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
    // SAFETY: the pool declined, so `segment` is still exclusively owned here
    // and `B` is the backend that allocated it; releasing the mapping is the
    // same step `deallocate_segment` takes when the retention cap is reached.
    match unsafe { release_segment_mapping::<B>(segment) } {
        SegmentRelease::Released => true,
        SegmentRelease::RetainedAfterFailure => {
            // SAFETY: the backend declined to release `segment`, so it remains a
            // valid, initialized, exclusively-owned `Segment`. Bypass the
            // retention cap (like `deallocate_segment_counted`) so a refused
            // mapping is not dropped when the pool lock is uncontended.
            unsafe { B::global_segment_pool().try_push_chain_unbounded(segment, segment, 1) }
        }
    }
}

/// Attempts to release one segment mapping to the backend.
///
/// # Monomorphization and ZST Static Routing
///
/// The backend parameter `B` acts as a Zero-Sized Type (ZST) policy marker. Calls
/// to this function are fully monomorphized by the compiler into direct machine-code
/// calls for the target backend, preserving the zero-cost abstraction invariant.
///
/// # Safety
///
/// This function is unsafe because it deallocates raw memory and releases the OS mapping.
/// The caller must guarantee:
/// - The `segment` pointer must be a valid, initialized `Segment` exclusively owned by the caller.
/// - The backend `B` must match the backend that allocated the segment.
#[inline]
pub unsafe fn release_segment_mapping<B: HasSegmentPool>(segment: *mut Segment) -> SegmentRelease {
    debug_assert!(
        !segment.is_null(),
        "release_segment_mapping received null segment"
    );
    // SAFETY: segment is a valid allocated Segment. We extract raw_alloc_ptr
    // and deallocate the original OS mapping.
    let released = unsafe {
        let raw_ptr = (*segment).raw_alloc_ptr;
        crate::mapping::unmap::<B>(raw_ptr, SEGMENT_MAPPING_SIZE)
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
    unsafe { purge_segment_pool_impl::<B>(warm_threshold) };
}

/// Purges retained mappings and reports bytes successfully unmapped by this sweep.
///
/// # Safety
///
/// Same requirements as [`purge_segment_pool`].
pub unsafe fn purge_segment_pool_counted<B: HasSegmentPool>() -> usize {
    // SAFETY: Same pool and backend contract.
    unsafe { purge_segment_pool_impl::<B>(0) }
}

unsafe fn purge_segment_pool_impl<B: HasSegmentPool>(warm_threshold: usize) -> usize {
    let pool = B::global_segment_pool();
    let mut purged = 0usize;
    let mut kept = 0usize;
    for node in pool.nodes() {
        if node.retained_count() == 0 {
            continue;
        }
        let (mut head, _count) = node.take_all();
        let mut keep_head: *mut Segment = core::ptr::null_mut();
        let mut keep_tail: *mut Segment = core::ptr::null_mut();
        let mut keep_len = 0usize;
        while !head.is_null() {
            let segment = head;
            // SAFETY: segment is exclusively owned by this sweep.
            head = unsafe { load_next_segment(segment) };
            if kept < warm_threshold {
                // SAFETY: `segment` is exclusively owned by this sweep.
                unsafe {
                    (*segment)
                        .next_free_segment
                        .store(keep_head, core::sync::atomic::Ordering::Relaxed);
                }
                if keep_tail.is_null() {
                    keep_tail = segment;
                }
                keep_head = segment;
                keep_len += 1;
                kept += 1;
                continue;
            }
            match unsafe { release_segment_mapping::<B>(segment) } {
                SegmentRelease::Released => purged += 1,
                SegmentRelease::RetainedAfterFailure => {
                    // SAFETY: the backend declined to release `segment`, so it
                    // remains exclusively owned; splice it and the remaining
                    // untouched tail back onto the node in one lock acquisition.
                    let mut rem_tail = segment;
                    let mut rem_len = 1usize;
                    let mut cur = head;
                    unsafe {
                        (*segment)
                            .next_free_segment
                            .store(head, core::sync::atomic::Ordering::Relaxed);
                    }
                    while !cur.is_null() {
                        rem_tail = cur;
                        rem_len += 1;
                        // SAFETY: `cur` is part of the detached chain.
                        cur = unsafe { load_next_segment(cur) };
                    }
                    unsafe { node.push_chain_unbounded(segment, rem_tail, rem_len) };
                    break;
                }
            }
        }
        if !keep_head.is_null() {
            // SAFETY: `keep_head..keep_tail` is a valid exclusively-owned chain.
            unsafe { node.push_chain_unbounded(keep_head, keep_tail, keep_len) };
        }
    }
    pool.record_purge(purged);
    // SAFETY: Releases all cached huge blocks back to the OS.
    let huge_bytes = unsafe { B::global_huge_pool().purge_counted::<B>() };
    purged
        .saturating_mul(SEGMENT_MAPPING_SIZE)
        .saturating_add(huge_bytes)
}

/// Drops the physical backing of every retained free segment without
/// removing them from the cache.
///
/// Detaches each node's retained chain in one lifetime-locked `take_all` swap,
/// asks the backend to reset the physical pages of each detached
/// segment's mapping, and pushes the segments back onto the pool so
/// they remain available for reuse. The address ranges stay owned by
/// the allocator; only the OS-visible RSS is released.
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
    if !B::SUPPORTS_PAGE_RESET {
        B::global_segment_pool().record_reset(0);
        return;
    }

    let pool = B::global_segment_pool();
    // Detach each node's chain in one lifetime-locked `take_all` swap, reset each
    // segment's user pages, and re-cache it (segments stay owned by the
    // allocator; only RSS drops). Batch-detaching costs one atomic swap per
    // node instead of one CAS per segment on the drain.
    let mut reset_count = 0usize;
    for node in pool.nodes() {
        if node.retained_count() == 0 {
            continue;
        }
        let (mut head, _count) = node.take_all();
        let mut return_head: *mut Segment = core::ptr::null_mut();
        let mut return_tail: *mut Segment = core::ptr::null_mut();
        let mut return_len = 0usize;
        while !head.is_null() {
            let segment = head;
            // SAFETY: `segment` is a node of the chain `take_all` atomically
            // detached from this pool, so it is a valid, exclusively-owned
            // `Segment`.
            head = unsafe { load_next_segment(segment) };
            unsafe {
                let reset_ptr = segment.cast::<u8>().add(ALLOC_PAGE_BYTES);
                let reset_size = SEGMENT_SIZE - ALLOC_PAGE_BYTES;
                if B::page_reset(reset_ptr, reset_size) {
                    reset_count += 1;
                }
                (*segment)
                    .next_free_segment
                    .store(return_head, core::sync::atomic::Ordering::Relaxed);
            }
            if return_tail.is_null() {
                return_tail = segment;
            }
            return_head = segment;
            return_len += 1;
        }
        if !return_head.is_null() {
            // SAFETY: `return_head..return_tail` is a valid exclusively-owned chain.
            unsafe { node.push_chain_unbounded(return_head, return_tail, return_len) };
        }
    }
    // One reset "call" per invocation, with the total reset count.
    pool.record_reset(reset_count);
}
