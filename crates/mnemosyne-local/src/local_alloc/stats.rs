use crate::local_alloc::{CROSS_THREAD_RECLAIMED_BLOCKS, ThreadAllocator};
use core::ptr::NonNull;
use core::sync::atomic::Ordering;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::constants::NUM_SIZE_CLASSES;
use mnemosyne_core::types::Page;

/// Occupancy counters for a single size class in the current thread allocator.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct SizeClassOccupancy {
    /// Pages holding at least one live allocation.
    pub active_pages: usize,
    /// Pages with no live allocation, retained for reuse rather than
    /// returned, so a refill of this size class costs no syscall.
    pub empty_pages: usize,
    /// Allocations currently handed out from this size class.
    pub live_allocations: usize,
    /// Slots across all pages of this size class, live or free.
    ///
    /// Against [`Self::live_allocations`] this gives the class's internal
    /// fragmentation: a large gap means pages are pinned by a few
    /// scattered survivors.
    pub total_slots: usize,
}

/// Snapshot of the current thread-local allocator state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ThreadAllocatorStats {
    /// Allocations currently handed out by this thread across every size
    /// class.
    pub current_thread_live_allocations: usize,
    /// Segments this thread owns and allocates from without coordination.
    pub current_thread_owned_segments: usize,
    /// Blocks freed by another thread and returned to this thread's pages.
    ///
    /// Cross-thread frees are queued to the owning thread rather than
    /// mutating its pages directly, so this counts the deferred returns
    /// that have been drained.
    pub cross_thread_reclaimed_blocks: usize,
    /// Times a size class exhausted its page and had to acquire another.
    ///
    /// The sum of the three sources below, and the headline number for how
    /// often the fast path fell through.
    pub page_refills: usize,
    /// Refills served from an empty page this thread already held — the
    /// cheapest outcome, no segment or OS work.
    pub recycled_pages: usize,
    /// Refills that carved a new page from an owned segment.
    pub fresh_pages: usize,
    /// Refills that required a new segment, the only source that can reach
    /// the OS backend.
    pub fresh_segments: usize,
    /// Segments inherited from threads that exited while still owning them.
    ///
    /// Adoption is what keeps a terminated thread's memory reusable
    /// instead of stranded until process exit.
    pub orphan_segments_adopted: usize,
    /// Sweeps over pages looking for empties to recycle.
    ///
    /// Against [`Self::recycled_pages`] this shows whether sweeping is
    /// paying for itself or scanning without finding reusable pages.
    pub recycle_sweeps: usize,
    /// Per-size-class occupancy, indexed by size class.
    pub size_class_occupancy: [SizeClassOccupancy; NUM_SIZE_CLASSES],
}

impl Default for ThreadAllocatorStats {
    fn default() -> Self {
        Self {
            current_thread_live_allocations: 0,
            current_thread_owned_segments: 0,
            cross_thread_reclaimed_blocks: 0,
            page_refills: 0,
            recycled_pages: 0,
            fresh_pages: 0,
            fresh_segments: 0,
            orphan_segments_adopted: 0,
            recycle_sweeps: 0,
            size_class_occupancy: [SizeClassOccupancy::default(); NUM_SIZE_CLASSES],
        }
    }
}

impl<B: HasSegmentPool> ThreadAllocator<B> {
    /// Returns a statistics snapshot for this thread allocator.
    ///
    /// The snapshot walks the allocator's active/full/empty page lists instead
    /// of every page in every owned segment. The page lists are the
    /// authoritative membership structure for initialized pages, so diagnostic
    /// work scales with pages that carry allocator state rather than
    /// `owned_segment_count * PAGES_PER_SEGMENT`.
    pub fn stats(&self) -> ThreadAllocatorStats {
        let mut snapshot = ThreadAllocatorStats {
            current_thread_owned_segments: self.owned_segment_count,
            // Process-wide total: the global fold point (contributions from
            // already-terminated threads) plus this live thread's own
            // not-yet-folded count. This reproduces the pre-split observable
            // for the calling thread exactly.
            cross_thread_reclaimed_blocks: CROSS_THREAD_RECLAIMED_BLOCKS.load(Ordering::Relaxed)
                + self.cross_thread_reclaimed,
            page_refills: self.page_refills,
            recycled_pages: self.recycled_pages,
            fresh_pages: self.fresh_pages,
            fresh_segments: self.fresh_segments,
            orphan_segments_adopted: self.orphan_segments_adopted,
            recycle_sweeps: self.recycle_sweeps,
            ..ThreadAllocatorStats::default()
        };

        for class in 0..NUM_SIZE_CLASSES {
            // SAFETY: `active_pages[class]`/`full_pages[class]` are the heads of
            // this allocator's own intrusive page lists; every linked `Page` is
            // live and owned by this thread, satisfying the read-only walk's
            // precondition.
            unsafe { accumulate_active_list(&mut snapshot, self.active_pages[class]) };
            unsafe { accumulate_active_list(&mut snapshot, self.full_pages[class]) };
        }
        // Empty pages are tracked separately: they retain stale size_class/block_size
        // from their last use, so they must not be counted as live active pages.
        // SAFETY: `empty_pages` is the head of this allocator's own empty-page
        // list; every linked `Page` is live and owned by this thread.
        unsafe { accumulate_empty_list(&mut snapshot, self.empty_pages) };

        snapshot
    }
}

/// Accumulates stats for pages in an active or full list.
/// Empty pages must not pass through this function — use `accumulate_empty_list`.
///
/// # Safety
///
/// `current` must be the head of an intrusive page list owned by the calling
/// thread's allocator; every `Page` reachable via `next_page` must be live for
/// the duration of the walk and not mutably aliased elsewhere.
unsafe fn accumulate_active_list(
    snapshot: &mut ThreadAllocatorStats,
    mut current: Option<NonNull<Page>>,
) {
    while let Some(page_ptr) = current {
        // SAFETY: `page_ptr` is a live, non-null `Page` from the caller-owned
        // list (its head, then each `next_page`); the shared `&` is sound
        // because no mutable borrow of the page is live during this read-only
        // diagnostic walk.
        let page = unsafe { page_ptr.as_ref() };
        if !page.block_size.is_zero() {
            let class = page.size_class.index();
            debug_assert!(class < NUM_SIZE_CLASSES);
            let occupancy = &mut snapshot.size_class_occupancy[class];
            occupancy.active_pages += 1;
            if page.alloc_count == 0 {
                occupancy.empty_pages += 1;
            }
            occupancy.live_allocations += page.alloc_count as usize;
            occupancy.total_slots += page.max_blocks();
            snapshot.current_thread_live_allocations += page.alloc_count as usize;
        }
        current = page.next_page;
    }
}

/// Accumulates stats for pages in the empty recycle list.
///
/// Empty pages retain stale `size_class`/`block_size` from their last active
/// use, so they must not be counted as live active pages or add to total_slots.
///
/// # Safety
///
/// `current` must be the head of the calling thread's allocator's empty-page
/// list; every `Page` reachable via `next_page` must be live for the duration
/// of the walk and not mutably aliased elsewhere.
unsafe fn accumulate_empty_list(
    snapshot: &mut ThreadAllocatorStats,
    mut current: Option<NonNull<Page>>,
) {
    while let Some(page_ptr) = current {
        // SAFETY: `page_ptr` is a live, non-null `Page` from the caller-owned
        // empty list; the shared `&` is sound because no mutable borrow of the
        // page is live during this read-only diagnostic walk.
        let page = unsafe { page_ptr.as_ref() };
        if !page.block_size.is_zero() {
            let class = page.size_class.index();
            debug_assert!(class < NUM_SIZE_CLASSES);
            snapshot.size_class_occupancy[class].empty_pages += 1;
        }
        current = page.next_page;
    }
}
