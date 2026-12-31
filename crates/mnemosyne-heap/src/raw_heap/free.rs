//! Deallocation path for [`RawHeap`]: small-page free-list return, the
//! re-entrancy-gated `free_owned`, and the large/huge release helpers.

use super::RawHeap;
use super::state::AllocatingGuard;
use core::ptr::NonNull;
use mnemosyne_core::AllocPolicy;
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::{
    Block, HasSegmentPool, Segment, commit_in_place_free, do_local_free_internal_policy,
    free_large_or_huge_raw_with_donor, huge_allocation_size_with_donor, poison_freed_bytes,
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
            // large/huge allocation, and `segment` carries the mapping donor
            // provenance for the metadata slot preceding `ptr`.
            unsafe {
                free_large_or_huge_raw_with_donor::<B>(
                    segment.cast(),
                    ptr,
                    P::ENABLE_POISONING,
                    P::POISON_FREE_BYTE,
                );
            }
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
        // SAFETY: `segment` is the live segment owning `page`; `page_index`
        // indexes its `keys` array (sized `PAGES_PER_SEGMENT`) and is the
        // page's own index, so the read is in bounds.
        let cookie = if encrypted {
            unsafe { Segment::cookie_for_dynamic(segment, true, page_index) }
        } else {
            debug_assert!(unsafe { Segment::free_list_mode_matches(segment, false) });
            0
        };

        // Gate before borrowing, as in `alloc_inner`.
        if self.is_allocating.get() {
            // Verify and preserve backward-edge canary across poisoning on
            // hardened re-entrant frees, matching `mnemosyne-local`.
            if encrypted && unsafe { Block::check_double_free(block, cookie) } {
                mnemosyne_core::abort::abort_on_corruption(
                    "Double free canary detected in RawHeap::free_owned",
                );
            }
            if P::ENABLE_POISONING {
                // SAFETY: `block` is a live small block of `page`; poisoning
                // stays within `block_size` bytes before pushing to the remote stack.
                unsafe {
                    poison_freed_bytes::<P>(block.cast::<u8>(), (*page).block_size.as_usize());
                }
            }
            if encrypted {
                // SAFETY: `block` is live and exclusively owned until pushed below.
                unsafe { Block::write_free_canary(block, cookie) };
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
            let randomized = (P::RANDOMIZE_ALLOCATION && encrypted)
                || unsafe { (*page).secondary_free.is_some() };
            // SAFETY: `page` is exclusively owned by this `RawHeap` during `free`.
            let secondary_free = unsafe { (*page).secondary_free };
            if Some(block_nn) == page_free || (randomized && Some(block_nn) == secondary_free) {
                mnemosyne_core::abort::abort_on_corruption(
                    "Double free detected on RawHeap page free-list head",
                );
            }
            // SAFETY: `block`/`page` passed the zero-count and head double-free
            // guards above, and `commit_in_place_free` is the shared SSOT for
            // active/current-segment in-place frees.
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

        let _guard = AllocatingGuard::enter(&self.is_allocating);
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
    }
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
    // Check `page_index > 0` before reading `(*page).block_size` so a
    // segment-aligned huge payload is never read as page metadata.
    if page_index > 0 {
        // SAFETY: `page_index > 0`, so `page` is initialized metadata for `ptr`.
        let block_size = unsafe { (*page).block_size };
        if !block_size.is_zero() {
            mnemosyne_prof::on_free(ptr, mnemosyne_core::FreedExtent::Block(block_size));
            return;
        }
    }
    // SAFETY: `segment` carries the full mapping donor provenance for `ptr`.
    let bytes = unsafe { huge_allocation_size_with_donor(segment.cast(), ptr) };
    mnemosyne_prof::on_free(
        ptr,
        mnemosyne_core::FreedExtent::Mapping(mnemosyne_core::HugeMappingBytes::new(bytes)),
    );
}
