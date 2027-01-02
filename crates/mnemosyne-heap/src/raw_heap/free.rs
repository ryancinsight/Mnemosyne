//! Deallocation path for [`RawHeap`]: small-page free-list return, the
//! re-entrancy-gated `free_owned`, and the large/huge release helpers.

use super::RawHeap;
use core::ptr::NonNull;
use mnemosyne_core::AllocPolicy;
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::{
    Block, HasSegmentPool, Segment, commit_in_place_free, do_local_free_internal_policy,
    free_large_or_huge_raw, poison_freed_bytes,
};

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> RawHeap<P, B> {
    /// # Safety
    ///
    /// `ptr` must be null or a live block previously returned by this
    /// `RawHeap`'s `alloc`, not yet freed. The allocator must be
    /// exclusively accessible (no concurrent access; brand-confined to one
    /// thread).
    #[inline(always)]
    pub(crate) unsafe fn free_owned_unchecked(&self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }

        // SAFETY: `ptr` was returned by this allocator, so it points into a
        // live, registered segment mapping; `locate_segment` rebuilds the header
        // pointer from the registry's copy of the mapping pointer, never from
        // `ptr`'s provenance (ADR 0012), and returns the mask-bounded page index.
        let (segment, page_index) = unsafe { mnemosyne_core::types::locate_segment(ptr) };
        // SAFETY: `segment` is that live header and `page_index` is bounded by
        // the `(PAGES_PER_SEGMENT - 1)` mask, so it indexes the `pages` array.
        // A raw place projection is used rather than `&mut Page`: the page's
        // own metadata is also written through segment-rooted projections
        // during the free below (`decrement_alloc_count_in_segment`), and a
        // live `&mut Page` across those writes is the aliasing violation
        // MN-438/MN-443 removed elsewhere.
        let page = unsafe { mnemosyne_core::types::locate_page(segment, page_index) };

        if mnemosyne_prof::has_free_work(ptr.addr()) {
            // SAFETY: `ptr`, `segment`, `page`, and `page_index` are the live
            // values just derived from a valid allocation; `record_free_profile`
            // only reads metadata inside the originating segment/mapping.
            unsafe { record_free_profile(ptr, segment, page, page_index) };
        }

        // SAFETY: `page` is the live page projection recovered above; its
        // `block_size` is initialized for every allocated block.
        if page_index == 0 || unsafe { (*page).block_size }.is_zero() {
            // SAFETY: `page_index == 0` or a zero `block_size` identifies a
            // large/huge allocation, whose deallocation path `ptr` was routed
            // through at alloc time; the `# Safety` contract guarantees `ptr`
            // is live and owned.
            unsafe { free_large_or_huge_raw::<B>(ptr, P::ENABLE_POISONING, P::POISON_FREE_BYTE) };
            return;
        }

        // SAFETY: `ptr` is a small-page block (`page_index != 0`,
        // `block_size != 0`) of the recovered `page`/`segment` at
        // `page_index`; `free_owned` consumes the matching block/page/segment
        // triple under the heap's exclusive access.
        unsafe { self.free_owned(ptr.cast::<Block>(), page, segment, page_index) };
    }

    /// # Safety
    ///
    /// `block` must be a live block of `page`, which must be `page_index` of
    /// the live `segment`; the three must be the matching triple recovered
    /// from one allocation. The allocator must be exclusively accessible.
    #[inline(always)]
    unsafe fn free_owned(
        &self,
        block: *mut Block,
        page: *mut mnemosyne_core::types::Page,
        segment: *mut Segment,
        page_index: usize,
    ) {
        // SAFETY: `segment` is the live segment from the caller's matching
        // triple per this function's `# Safety` contract; `free_list_encrypted`
        // only reads the segment's own initialized policy flag.
        let encrypted = unsafe { mnemosyne_core::types::Segment::free_list_encrypted(segment) };
        // Gate before borrowing, as in `alloc_small`.
        if self.is_allocating.get() {
            let cookie = if encrypted {
                // SAFETY: `segment` and `page_index` identify the live
                // initialized segment and its key slot for this block.
                unsafe { Segment::cookie_for_dynamic(segment, true, page_index) }
            } else {
                0
            };
            if encrypted {
                // SAFETY: `block` is a live small block of `page`; checking the
                // backward-edge canary before poisoning catches re-entrant
                // double frees under `HardenedPolicy`.
                if unsafe { Block::check_double_free(block, cookie) } {
                    mnemosyne_core::abort::abort_on_corruption(
                        "free: backward-edge canary intact (double free)",
                    );
                }
            }
            if P::ENABLE_POISONING {
                // SAFETY: `block` is a live small block of `page`; poisoning
                // stays within `block_size` bytes before pushing to the remote stack.
                unsafe {
                    poison_freed_bytes::<P>(block.cast::<u8>(), (*page).block_size.as_usize());
                }
            }
            if encrypted {
                // SAFETY: written after poisoning and before `push_located`
                // publishes `block` onto the atomic `thread_free` stack.
                unsafe {
                    Block::write_free_canary(block, cookie);
                }
            }
            // SAFETY: re-entrant free while the allocator is mid-operation;
            // `block` is a non-null live block of `page` (allocator
            // invariant), so `new_unchecked` is sound and the page-local
            // atomic free list takes ownership of it.
            unsafe {
                (*page).thread_free.push_located(
                    NonNull::new_unchecked(block),
                    segment,
                    page_index,
                    encrypted,
                );
            }
            return;
        }

        // SAFETY: `page` is the live page projection from the caller's
        // matching triple; these read its own initialized metadata.
        let page_free = unsafe { (*page).free };
        let page_alloc_count = unsafe { (*page).alloc_count };
        // SAFETY: `segment` is the live segment owning `page`; `page_index`
        // indexes its `keys` array (sized `PAGES_PER_SEGMENT`) and is the
        // page's own index, so the read is in bounds.
        let cookie = if encrypted {
            unsafe { Segment::cookie_for_dynamic(segment, true, page_index) }
        } else {
            debug_assert!(unsafe { Segment::free_list_mode_matches(segment, false) });
            0
        };
        // SAFETY: `segment` is the live header and this heap is its owner, which
        // is `Segment::is_current`'s owner-only contract. Full pages
        // (`list_state == 2`) route through `do_local_free_internal_policy` so
        // `full -> active` wake and `DELAY_PAGE_WAKE` hysteresis run.
        if unsafe { (*page).list_state } != 2
            && (page_alloc_count != 1 || unsafe { Segment::is_current(segment) })
        {
            if page_alloc_count == 0 {
                mnemosyne_core::abort::abort_on_corruption(
                    "RawHeap free on page with zero alloc_count",
                );
            }
            let block_nn = unsafe { NonNull::new_unchecked(block) };
            if Some(block_nn) == page_free || Some(block_nn) == unsafe { (*page).secondary_free } {
                mnemosyne_core::abort::abort_on_corruption(
                    "Double free detected on RawHeap page free-list head",
                );
            }
            // SAFETY: `page` is the live page projection owned exclusively by
            // this heap per the `# Safety` contract.
            let randomized = unsafe { Segment::page_randomized(segment, page_index) }
                || unsafe { (*page).secondary_free.is_some() };
            // SAFETY: `block` is a live non-null block of `page` (allocator
            // invariant); `commit_in_place_free` checks the canary before
            // poisoning, rewrites the canary, links the block via
            // `Page::choose_free_head` when `randomized`, and decrements
            // `alloc_count`.
            unsafe {
                commit_in_place_free::<P>(
                    block,
                    page,
                    cookie,
                    encrypted,
                    page_alloc_count,
                    randomized,
                );
            }
            return;
        }

        self.is_allocating.set(true);
        // SAFETY: exclusive, thread-confined access per the `# Safety` contract
        // and the gate above.
        let alloc = unsafe { &mut *self.allocator.get() };
        // SAFETY: the matching `block`/`page`/`segment`/`page_index` triple
        // from the `# Safety` contract is passed to the policy-aware internal
        // free under the exclusive `alloc` borrow with `is_allocating` raised.
        let became_empty = unsafe {
            do_local_free_internal_policy::<P, B>(alloc, block, page, segment, page_index)
        };

        if became_empty {
            // SAFETY: `alloc` is the exclusively-borrowed allocator; recording
            // a defrag operation only mutates its own bookkeeping.
            unsafe { alloc.record_defrag_operation(true) };
        }

        self.is_allocating.set(false);
    }
}

/// # Safety
///
/// `ptr` must be a live block of this allocator and `segment`/`page`/`page_index`
/// the segment metadata recovered from it, as in `free_owned_unchecked`.
#[inline(always)]
unsafe fn allocation_size(
    ptr: *mut u8,
    segment: *mut Segment,
    page: *const mnemosyne_core::types::Page,
    page_index: usize,
) -> mnemosyne_core::FreedExtent {
    // Check `page_index > 0` before reading `(*page).block_size` so a
    // segment-aligned huge payload is never read as page metadata.
    if page_index > 0 {
        // SAFETY: `page_index > 0`, so `page` is initialized metadata for `ptr`.
        let block_size = unsafe { (*page).block_size };
        if !block_size.is_zero() {
            return mnemosyne_core::FreedExtent::Block(block_size);
        }
    }
    // SAFETY: `segment` carries the full mapping donor provenance for `ptr`.
    let owner = unsafe { mnemosyne_core::types::huge_back_pointer_with_donor(segment.cast(), ptr) };
    // SAFETY: `ptr`/`owner` are the live block and its owning segment.
    mnemosyne_core::FreedExtent::Mapping(mnemosyne_core::HugeMappingBytes::new(unsafe {
        huge_or_large_size(ptr, owner)
    }))
}

/// # Safety
///
/// `segment` must be the live segment owning `ptr`'s large/huge mapping
/// (as recovered from the metadata slot preceding the payload).
#[inline(always)]
unsafe fn huge_or_large_size(ptr: *mut u8, segment: *mut Segment) -> usize {
    // SAFETY: `segment` is the live owning segment; the actual reservation for a
    // large/huge block is the raw mapping suffix, which may exceed the
    // requested payload size when alignment or prefix slack is present.
    unsafe { (*segment).huge_mapping_suffix_from(ptr) }
}

/// # Safety
///
/// `ptr`, `segment`, `page`, and `page_index` must be the live values recovered
/// for a valid allocation in `free_owned_unchecked`.
#[cold]
#[inline(never)]
unsafe fn record_free_profile(
    ptr: *mut u8,
    segment: *mut Segment,
    page: *const mnemosyne_core::types::Page,
    page_index: usize,
) {
    // SAFETY: forwarded from `free_owned_unchecked`; `allocation_size` only
    // reads metadata inside the live segment/mapping.
    let freed = unsafe { allocation_size(ptr, segment, page, page_index) };
    mnemosyne_prof::on_free(ptr, freed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::alloc::Layout;
    use mnemosyne_backend::MemoryBackendWrapper as Backend;
    use mnemosyne_core::HardenedPolicy;
    use mnemosyne_local::internal::{PAGE_SHIFT, PAGES_PER_SEGMENT, SEGMENT_SIZE};

    #[test]
    fn reentrant_hardened_free_writes_canary_before_pushing_thread_free() {
        let heap = RawHeap::<HardenedPolicy, Backend>::new();
        let layout = Layout::from_size_align(64, 16).expect("layout");
        let ptr = heap.alloc(layout);
        assert!(!ptr.is_null());

        let ptr_val = ptr as usize;
        let segment = (ptr_val & !(SEGMENT_SIZE - 1)) as *mut Segment;
        let page_index = (ptr_val >> PAGE_SHIFT) & (PAGES_PER_SEGMENT - 1);
        // SAFETY: `ptr` is a live small block owned by `heap` under `HardenedPolicy`.
        let cookie = unsafe { Segment::cookie_for_dynamic(segment, true, page_index) };

        heap.is_allocating.set(true);
        // SAFETY: `ptr` is a live block allocated by `heap` above.
        unsafe { heap.free_owned_unchecked(ptr) };
        heap.is_allocating.set(false);

        // SAFETY: `ptr` is a valid small block (>= 16 bytes) now carrying a
        // backward-edge free canary written before `push_located`.
        assert!(unsafe { Block::check_double_free(ptr.cast::<Block>(), cookie) });

        // Drain via normal alloc so segment teardown stays clean.
        let again = heap.alloc(layout);
        assert!(!again.is_null());
        // SAFETY: `again` is a live block allocated by `heap`.
        unsafe { heap.free_owned_unchecked(again) };
    }

    #[test]
    fn hardened_in_place_free_populates_secondary_free() {
        let heap = RawHeap::<HardenedPolicy, Backend>::new();
        let layout = Layout::from_size_align(64, 16).expect("layout");
        let mut ptrs = [core::ptr::null_mut::<u8>(); 32];
        for slot in &mut ptrs {
            let p = heap.alloc(layout);
            assert!(!p.is_null());
            *slot = p;
        }
        // Keep `ptrs[0]` pinned so the page stays active and every subsequent
        // free takes the in-place `commit_in_place_free` arm.
        // SAFETY: `ptrs[0]` is a live block returned by `heap`.
        let (segment, page_index) = unsafe { mnemosyne_core::types::locate_segment(ptrs[0]) };
        // SAFETY: matching live segment/page_index triple.
        let page = unsafe { mnemosyne_core::types::locate_page(segment, page_index) };

        let mut saw_secondary_free = false;
        for &p in &ptrs[1..] {
            // SAFETY: each `p` is a live block owned by `heap`.
            unsafe { heap.free_owned_unchecked(p) };
            // SAFETY: `page` is live while `ptrs[0]` remains allocated.
            if unsafe { (*page).secondary_free }.is_some() {
                saw_secondary_free = true;
            }
        }
        assert!(
            saw_secondary_free,
            "HardenedPolicy in-place frees must populate page.secondary_free"
        );
        // SAFETY: `ptrs[0]` is the final live block owned by `heap`.
        unsafe { heap.free_owned_unchecked(ptrs[0]) };
    }

    #[test]
    fn secure_in_place_free_populates_secondary_free_past_exhaustion() {
        use mnemosyne_core::policy::SecurePolicy;

        let heap = RawHeap::<SecurePolicy, Backend>::new();
        let layout = Layout::from_size_align(4096, 16).expect("layout");
        let first = heap.alloc(layout);
        assert!(!first.is_null());
        // SAFETY: `first` is a live block returned by `heap`.
        let (segment, page_index) = unsafe { mnemosyne_core::types::locate_segment(first) };
        // SAFETY: matching live segment/page_index triple.
        let page = unsafe { mnemosyne_core::types::locate_page(segment, page_index) };

        let mut ptrs = crate::std_alloc::vec::Vec::new();
        ptrs.push(first);
        while unsafe { (*page).free.is_some() || (*page).secondary_free.is_some() } {
            let p = heap.alloc(layout);
            assert!(!p.is_null());
            ptrs.push(p);
        }
        assert!(unsafe { (*page).secondary_free.is_none() });

        // Keep `ptrs[0]` pinned so subsequent frees stay on the active page.
        let mut saw_secondary_free = false;
        for &p in &ptrs[1..] {
            // SAFETY: each `p` is a live block owned by `heap`.
            unsafe { heap.free_owned_unchecked(p) };
            // SAFETY: `page` is live while `ptrs[0]` remains allocated.
            if unsafe { (*page).secondary_free }.is_some() {
                saw_secondary_free = true;
            }
        }
        assert!(
            saw_secondary_free,
            "SecurePolicy RawHeap frees past exhaustion must re-populate page.secondary_free"
        );
        // SAFETY: `ptrs[0]` is the final live block owned by `heap`.
        unsafe { heap.free_owned_unchecked(ptrs[0]) };
    }
}
