//! Cold allocation path for [`super::super::ThreadAllocator`]: the slow route
//! when `alloc_class` finds no ready active-page block.
//!
//! Three stages in sequence:
//! 1. [`ThreadAllocator::alloc_cold`] — reclaim / move-full / get-new-page dispatch.
//! 2. [`ThreadAllocator::get_new_page`] — page acquisition from the empty list,
//!    current segment, or a freshly acquired segment.
//! 3. [`acquire_policy_compatible_segment`] — pop segments until one whose
//!    free-list mode matches policy `P` is found; defer incompatibles.

use crate::local_alloc::ThreadAllocator;
use core::ffi::c_void;
use core::ptr::NonNull;
use mnemosyne_arena::{AcquiredSegment, HasSegmentPool};
use mnemosyne_core::constants::PAGES_PER_SEGMENT;
use mnemosyne_core::policy::AllocPolicy;
use mnemosyne_core::size_class::class_to_size;
use mnemosyne_core::types::{Page, Segment};

use super::super::page::{
    BlockZeroState, try_allocate_page_local_dynamic_with_zero_state,
    try_reclaim_and_allocate_dynamic,
};
use super::segment_acquisition::acquire_policy_compatible_segment;

impl<B: HasSegmentPool> ThreadAllocator<B> {
    /// Cold path for allocating a block when active pages are full.
    ///
    /// Marked as `#[inline(never)]` to prevent pollution of instruction cache.
    ///
    /// # Safety
    ///
    /// The caller must ensure that the allocator is in a valid state, the size
    /// class index is within bounds of the `active_pages` array, and the policy
    /// mode matches the mode used by all pages already owned by this allocator.
    #[inline(never)]
    pub unsafe fn alloc_cold<P: AllocPolicy>(&mut self, class: usize) -> *mut u8 {
        // SAFETY: forwarded — same contract.
        unsafe {
            self.alloc_cold_raw(
                class,
                P::ENABLE_FREE_LIST_ENCRYPTION,
                P::RANDOMIZE_ALLOCATION,
                false,
                core::ptr::null_mut(),
            )
            .0
        }
    }

    /// Cold allocation entry used after `thread_alloc_checked` already tried
    /// reclaiming the head active page.
    ///
    /// # Safety
    ///
    /// Same contract as [`Self::alloc_cold`]. `owner_slot_ptr`, when non-null,
    /// must carry full `LocalAllocatorSlot` provenance for `self`.
    #[cfg(test)]
    #[inline(never)]
    pub(crate) unsafe fn alloc_cold_skip_head_reclaim<P: AllocPolicy>(
        &mut self,
        class: usize,
        skip_head_reclaim: bool,
        owner_slot_ptr: *mut c_void,
    ) -> *mut u8 {
        // SAFETY: forwarded — same contract.
        unsafe {
            self.alloc_cold_skip_head_reclaim_with_zero_state::<P>(
                class,
                skip_head_reclaim,
                owner_slot_ptr,
            )
            .0
        }
    }

    /// Like [`Self::alloc_cold_skip_head_reclaim`], also returning the
    /// allocated block's proven [`BlockZeroState`].
    ///
    /// # Safety
    ///
    /// Same contract as [`Self::alloc_cold`]. `owner_slot_ptr`, when non-null,
    /// must carry full `LocalAllocatorSlot` provenance for `self`.
    #[inline(never)]
    pub(crate) unsafe fn alloc_cold_skip_head_reclaim_with_zero_state<P: AllocPolicy>(
        &mut self,
        class: usize,
        skip_head_reclaim: bool,
        owner_slot_ptr: *mut c_void,
    ) -> (*mut u8, BlockZeroState) {
        // SAFETY: forwarded — same contract.
        unsafe {
            self.alloc_cold_raw(
                class,
                P::ENABLE_FREE_LIST_ENCRYPTION,
                P::RANDOMIZE_ALLOCATION,
                skip_head_reclaim,
                owner_slot_ptr,
            )
        }
    }

    /// Non-generic cold allocation body.
    ///
    /// `alloc_cold<P>` was `#[inline(never)]` with `3P × N backends` binary copies.
    /// Extracting the body here (parameterised by two bools instead of a full
    /// policy type) reduces it to `N` copies — one per backend.
    ///
    /// # Safety
    ///
    /// Same contract as `alloc_cold`.
    #[inline(never)]
    pub(super) unsafe fn alloc_cold_raw(
        &mut self,
        class: usize,
        enable_encryption: bool,
        randomize: bool,
        mut skip_first_reclaim: bool,
        owner_slot_ptr: *mut c_void,
    ) -> (*mut u8, BlockZeroState) {
        // SAFETY: this is an `unsafe fn`; the caller upholds the allocator
        // invariants, and `record_defrag_operation` only modifies bookkeeping.
        unsafe { self.record_defrag_operation(true) };
        // 1. Walk exhausted active pages to `full_pages` until one can satisfy
        //    the request or the active list is empty.
        while let Some(active_ptr) = unsafe { *self.active_pages.get_unchecked(class) } {
            let active_page = active_ptr.as_ptr();
            if !skip_first_reclaim {
                if let Some((block, zero_state)) = unsafe {
                    try_allocate_page_local_dynamic_with_zero_state(
                        active_page,
                        enable_encryption,
                        randomize,
                    )
                } {
                    return (block.as_ptr().cast::<u8>(), zero_state);
                }
                if let Some(block) = unsafe {
                    try_reclaim_and_allocate_dynamic(
                        active_page,
                        &mut self.cross_thread_reclaimed,
                        enable_encryption,
                        randomize,
                    )
                } {
                    return (block.as_ptr().cast::<u8>(), BlockZeroState::Dirty);
                }
            }
            skip_first_reclaim = false;
            // Truly full — move to full_pages.
            // SAFETY: `active_ptr` is the live active page, `class` is valid.
            unsafe {
                self.unlink_page(active_ptr.as_ptr(), class);
                self.push_full_page(active_ptr, class);
            }
        }

        // 2. Check if any page in full_pages has reclaimed cross-thread frees.
        // Bounded to 16 pages to avoid cache-missing 128 headers per refill.
        // `Page::reclaim_thread_free_in_segment` clears the segment wake bit
        // before draining `thread_free` (zero lost wakes, zero stale bits).
        // SAFETY: `class` is a caller-validated size-class index.
        let mut curr_opt = unsafe { *self.full_pages.get_unchecked(class) };
        let mut checked = 0;
        while let Some(page_ptr) = curr_opt {
            if checked >= 16 {
                break;
            }
            checked += 1;
            // SAFETY: `page_ptr` was walked from this allocator's own
            // `full_pages[class]` list, so the page is live and exclusively
            // owned by this thread.
            let page = page_ptr.as_ptr();
            // SAFETY: `page` is owned by this allocator. Since it is in full_pages,
            // we know it has no local free blocks. We only need to check for cross-thread frees to reclaim.
            let block_opt = unsafe {
                try_reclaim_and_allocate_dynamic(
                    page,
                    &mut self.cross_thread_reclaimed,
                    enable_encryption,
                    randomize,
                )
            };
            if let Some(block) = block_opt {
                if unsafe { ((*page).alloc_count as usize) < (*page).max_blocks() } {
                    // Page is no longer full! Move it back to active list.
                    // SAFETY: `page_ptr` is a live `Page` owned by this
                    // allocator (just walked from `full_pages[class]`), and
                    // `class` is the caller-validated size-class index keying
                    // that list, so it matches the page's own size class.
                    unsafe {
                        let _ = self.move_full_page_to_active(page_ptr, class);
                    }
                }
                return (block.as_ptr().cast::<u8>(), BlockZeroState::Dirty);
            }
            curr_opt = unsafe { (*page).next_page };
        }

        // 2b. Wake-bit fallback over owned segments so full pages past the
        // 16-page scan cap still reclaim remote frees without carving new pages.
        let mut seg = self.owned_segments_head;
        while !seg.is_null() {
            // SAFETY: `seg` walks this allocator's own owned-segments chain, so
            // it is live and exclusively owned by this thread.
            let mut wake_bits = unsafe { Segment::remote_free_pages_mask(seg) } & !1_u64;
            while wake_bits != 0 {
                let page_idx = wake_bits.trailing_zeros() as usize;
                wake_bits &= wake_bits - 1;
                if page_idx >= PAGES_PER_SEGMENT {
                    break;
                }
                // SAFETY: `seg` is live and `page_idx` is in `1..PAGES_PER_SEGMENT`,
                // so `page` inherits the segment's provenance.
                let page = unsafe { Page::page_in_segment(seg, page_idx) };
                // SAFETY: `page` is live and owned by this thread. Checking
                // `list_state == 2` ensures it is linked in `full_pages[class]`
                // before `move_full_page_to_active`.
                if unsafe { (*page).list_state == 2 && (*page).size_class.index() == class } {
                    // Clear the wake bit BEFORE inspecting `thread_free` so a
                    // concurrent remote push cannot race past `is_empty()` and
                    // have its newly-set wake bit wiped afterward.
                    // SAFETY: `seg` is live and `page_idx` is bounded above.
                    let _ = unsafe { Segment::take_remote_free_page(seg, page_idx) };
                    if let Some(block) = unsafe {
                        try_reclaim_and_allocate_dynamic(
                            page,
                            &mut self.cross_thread_reclaimed,
                            enable_encryption,
                            randomize,
                        )
                    } {
                        if unsafe { ((*page).alloc_count as usize) < (*page).max_blocks() } {
                            // SAFETY: `page` is non-null, owned by this allocator,
                            // and confirmed linked in `full_pages[class]` above.
                            unsafe {
                                let _ = self
                                    .move_full_page_to_active(NonNull::new_unchecked(page), class);
                            }
                        }
                        return (block.as_ptr().cast::<u8>(), BlockZeroState::Dirty);
                    }
                }
            }
            // SAFETY: `seg` is a live node in this allocator's owned chain.
            seg = unsafe { (*seg).next_owned_segment };
        }

        // 3. Allocate a brand new page
        // SAFETY: `class` is the caller-validated size-class index, satisfying
        // `get_new_page`'s implicit bounds expectation; it returns either null
        // (handled below) or a page freshly installed into `active_pages`.
        let new_page_ptr = unsafe {
            self.get_new_page_dynamic(class, enable_encryption, randomize, owner_slot_ptr)
        };
        if new_page_ptr.is_null() {
            return (core::ptr::null_mut(), BlockZeroState::Dirty);
        }
        self.page_refills += 1;

        // SAFETY: `new_page_ptr` is the non-null pointer just returned by
        // `get_new_page`, pointing to an initialized `Page` inside a segment
        // owned exclusively by this thread.
        let page = new_page_ptr;
        let zero_state = unsafe {
            let page_index = (*page).index_in_segment();
            let seg = Page::parent_segment_of(page);
            let is_zeroed = ((*seg).page_zeroed_mask & (1_u32 << page_index)) != 0;
            if !is_zeroed {
                BlockZeroState::Dirty
            } else if randomize {
                BlockZeroState::CleanExceptFreeHeader
            } else if (*page).free.is_none() && (*page).secondary_free.is_none() {
                BlockZeroState::CleanAll
            } else {
                BlockZeroState::Dirty
            }
        };
        // SAFETY: `get_new_page` guarantees an active page whose free list or
        // bump range holds at least one block.
        let block = unsafe { Page::pop_block_dynamic(page, enable_encryption, randomize) };

        // SAFETY: `page` is the active page above with one block just popped;
        // `increment_alloc_count` derives segment/index internally.
        unsafe { Page::increment_alloc_count(page) };

        // If it becomes full immediately, move to full list
        if unsafe { (*page).alloc_count as usize == (*page).max_blocks() } {
            // SAFETY: `new_page_ptr` is the non-null page from `get_new_page`,
            // so `NonNull::new_unchecked` is valid; `class` is the
            // caller-validated size class the page was installed under, keeping
            // the unlink-then-push consistent with the page's list membership.
            unsafe {
                let ptr = NonNull::new_unchecked(new_page_ptr);
                self.unlink_page(ptr.as_ptr(), class);
                self.push_full_page(ptr, class);
            }
        }
        (block.as_ptr().cast::<u8>(), zero_state)
    }

    /// Non-generic body of `get_new_page`.
    ///
    /// # Safety
    ///
    /// Same contract as `get_new_page`.
    pub(crate) unsafe fn get_new_page_dynamic(
        &mut self,
        class: usize,
        enable_encryption: bool,
        randomize: bool,
        owner_slot_ptr: *mut c_void,
    ) -> *mut Page {
        let block_size = class_to_size(class);

        // SAFETY: `pop_best_empty_page` accesses this allocator's own empty-page
        // list under exclusive `&mut self` — no concurrent access is possible.
        if let Some(page_ptr) = unsafe { self.pop_best_empty_page() } {
            // SAFETY: `page_ptr` is a live empty page; segment/index are derived
            // from the page's own metadata, exclusively owned by this allocator.
            unsafe {
                let page = page_ptr.as_ptr();
                let segment = Page::parent_segment_of(page);
                let page_index = (*page).page_index as usize;
                if !self.setup_and_activate_page_dynamic(
                    page,
                    segment,
                    page_index,
                    class,
                    block_size,
                    enable_encryption,
                    randomize,
                ) {
                    self.push_empty_page(page_ptr);
                    return core::ptr::null_mut();
                }
                self.recycled_pages += 1;
                return page;
            }
        }

        // Prefer never-used pages in the current segment.
        while self.current_segment.is_none() || self.next_page_index >= PAGES_PER_SEGMENT {
            // SAFETY: acquires a policy-compatible segment from the OS/pools;
            // policy-incompatible orphans are returned to the orphan pool.
            let Some(acquired) =
                (unsafe { acquire_policy_compatible_segment::<B>(enable_encryption) })
            else {
                return core::ptr::null_mut();
            };
            match acquired {
                AcquiredSegment::Orphan(seg_ptr) => {
                    self.orphan_segments_adopted += 1;
                    let mut found_page: *mut Page = core::ptr::null_mut();
                    let mut found_page_index = 0;
                    let mut adopted_active_for_class: *mut Page = core::ptr::null_mut();
                    // SAFETY: `seg_ptr` is a live, mapped orphan segment from
                    // `acquire_segment` and is now claimed exclusively by this
                    // thread; `push_owned_segment` stamps ownership before any
                    // other thread can observe it. Every `pages[i]` for
                    // `i in 1..PAGES_PER_SEGMENT` is within the segment's page
                    // array, so each raw page projection is in-bounds and each
                    // `NonNull::new_unchecked(page_ptr)`
                    // wraps a non-null interior pointer into that array.
                    unsafe {
                        self.push_owned_segment_dynamic(seg_ptr, enable_encryption, owner_slot_ptr);

                        self.set_current_segment(Some(NonNull::new_unchecked(seg_ptr)));
                        self.next_page_index = PAGES_PER_SEGMENT;

                        (*seg_ptr).page_linked_mask = 0;

                        let medium_mask = (*seg_ptr).medium_page_mask;
                        for i in 1..PAGES_PER_SEGMENT {
                            let page_ptr = &raw mut (*seg_ptr).pages[i];
                            let bit = 1_u32 << i;
                            if (medium_mask & bit) != 0 {
                                let state = (*page_ptr).list_state;
                                let span = (*page_ptr).page_span as usize;
                                if state == crate::local_alloc::medium::MEDIUM_LIST_LIVE
                                    && crate::local_alloc::medium::valid_medium_run(i, span)
                                {
                                    let run_mask =
                                        crate::local_alloc::medium::page_range_mask(i, i + span);
                                    (*seg_ptr).page_zeroed_mask &= !run_mask;
                                    let reclaimed =
                                        Page::reclaim_thread_free_if_present_for_policy(seg_ptr, i);
                                    if reclaimed > 0 {
                                        self.record_cross_thread_reclaimed(reclaimed);
                                    }
                                    if (*page_ptr).alloc_count == 0 {
                                        (*seg_ptr).page_occupied_mask &= !run_mask;
                                        self.push_medium_free_run(
                                            seg_ptr,
                                            NonNull::new_unchecked(page_ptr),
                                            i,
                                            span,
                                        );
                                    }
                                } else if state == crate::local_alloc::medium::MEDIUM_LIST_FREE
                                    && crate::local_alloc::medium::valid_medium_run(i, span)
                                {
                                    self.push_medium_free_run(
                                        seg_ptr,
                                        NonNull::new_unchecked(page_ptr),
                                        i,
                                        span,
                                    );
                                }
                                // Tail pages of medium runs stay reserved in `medium_page_mask`
                                // and must never be handed out to small size classes.
                                continue;
                            }
                            let has_content = !((*page_ptr).block_size.is_zero());

                            // Reclaim cross-thread frees for pages that were
                            // previously allocated from; skip fresh pages.
                            if has_content {
                                // Prior owner may have freed dirty blocks while
                                // leaving bump pages untouched; clear zeroed bit.
                                (*seg_ptr).page_zeroed_mask &= !bit;
                                let encrypted = (*seg_ptr).free_list_encrypted;
                                debug_assert_eq!(
                                    encrypted, enable_encryption,
                                    "adopted an orphan whose free-list mode does not match the policy"
                                );
                                let reclaimed =
                                    Page::reclaim_thread_free_if_present_for_policy(seg_ptr, i);
                                if reclaimed > 0 {
                                    self.record_cross_thread_reclaimed(reclaimed);
                                }
                            }

                            // Route the page: live allocations → active/full;
                            // empty (whether fresh or drained) → first-found slot
                            // or the recycling empty list.
                            if has_content && (*page_ptr).alloc_count > 0 {
                                let pg_class = (*page_ptr).size_class.index();
                                let ptr = NonNull::new_unchecked(page_ptr);
                                if ((*page_ptr).alloc_count as usize) < (*page_ptr).max_blocks() {
                                    self.push_active_page(ptr, pg_class);
                                    if pg_class == class && adopted_active_for_class.is_null() {
                                        adopted_active_for_class = page_ptr;
                                    }
                                } else {
                                    self.push_full_page(ptr, pg_class);
                                }
                            } else if found_page.is_null() {
                                found_page = page_ptr;
                                found_page_index = i;
                            } else {
                                self.push_empty_page(NonNull::new_unchecked(page_ptr));
                            }
                        }
                    }

                    if !adopted_active_for_class.is_null() {
                        if !found_page.is_null() {
                            // SAFETY: `found_page` is a live unlinked empty page
                            // inside the adopted segment.
                            unsafe {
                                self.push_empty_page(NonNull::new_unchecked(found_page));
                            }
                        }
                        return adopted_active_for_class;
                    }

                    if !found_page.is_null() {
                        // SAFETY: `found_page` is a live page in `seg_ptr`'s
                        // array at `found_page_index`, exclusively owned by
                        // this allocator after the adoption above.
                        unsafe {
                            if !self.setup_and_activate_page_dynamic(
                                found_page,
                                seg_ptr,
                                found_page_index,
                                class,
                                block_size,
                                enable_encryption,
                                randomize,
                            ) {
                                self.push_empty_page(NonNull::new_unchecked(found_page));
                                return core::ptr::null_mut();
                            }
                        }
                        return found_page;
                    }

                    // When no empty page was found, loop back to acquire another
                    // segment instead of recursing.
                }
                AcquiredSegment::Free(seg_ptr) => {
                    self.fresh_segments += 1;
                    // Fresh (or pool-retained) segment initialization.
                    // SAFETY: seg_ptr is valid, exclusive to this thread, and initialized.
                    // We set owner and insert it at the head of our owned segment list.
                    unsafe {
                        self.push_owned_segment_dynamic(seg_ptr, enable_encryption, owner_slot_ptr);
                        self.set_current_segment(Some(NonNull::new_unchecked(seg_ptr)));
                    }
                    self.next_page_index = 1; // page 0 is segment header
                }
            }
        }

        let Some(seg) = self.current_segment else {
            return core::ptr::null_mut();
        };
        let seg = seg.as_ptr();
        let page_index = self.next_page_index;
        // SAFETY: `seg` is a valid segment owned by this thread, and the loop
        // above exits only with `next_page_index < PAGES_PER_SEGMENT`.
        let page_ptr = unsafe { mnemosyne_core::types::Page::page_in_segment(seg, page_index) };
        self.next_page_index += 1;

        // SAFETY: `seg` is the current live segment; `page_index` was validated
        // against `PAGES_PER_SEGMENT` by the refill condition above.
        unsafe {
            if !self.setup_and_activate_page_dynamic(
                page_ptr,
                seg,
                page_index,
                class,
                block_size,
                enable_encryption,
                randomize,
            ) {
                self.next_page_index -= 1;
                return core::ptr::null_mut();
            }
        }

        self.fresh_pages += 1;
        page_ptr
    }
}

#[cfg(test)]
mod tests {
    use super::ThreadAllocator;
    use mnemosyne_backend::MemoryBackendWrapper as Backend;
    use mnemosyne_core::MemoryBackend;
    use mnemosyne_core::constants::{
        ALLOC_PAGE_BYTES, MAX_SMALL_ALLOC_SIZE, PAGE_SHIFT, PAGES_PER_SEGMENT,
    };
    use mnemosyne_core::policy::StandardPolicy;
    use mnemosyne_core::size_class::{class_to_max_blocks, size_to_class};
    use mnemosyne_core::types::{Page, Segment};

    struct SendPtr(*mut u8);

    // SAFETY: test-only transfer of a single live heap block to a dedicated
    // thread that frees it back to the owner's remote-free queue.
    unsafe impl Send for SendPtr {}

    #[test]
    fn alloc_cold_reclaims_deep_full_page_via_wake_bit_fallback() {
        const {
            assert!(
                !Backend::ENABLE_CPU_CACHE,
                "wake-bit fallback test expects per-CPU cache disabled on Backend"
            );
        }
        let _guard = crate::local_alloc::TEST_LOCK.acquire();
        let class = size_to_class(MAX_SMALL_ALLOC_SIZE).expect("max small size has a class");
        let max_blocks = class_to_max_blocks(class);
        // 21 pages filled: 20 already on `full_pages` plus 1 exhausted active
        // page that `alloc_cold` moves to the head before scanning.
        let total_blocks = 21 * max_blocks;

        let mut alloc = ThreadAllocator::<Backend>::new();
        let mut blocks = std::vec::Vec::with_capacity(total_blocks);
        for _ in 0..total_blocks {
            // SAFETY: `alloc` is live and `class` is a valid small class.
            let ptr = unsafe { alloc.alloc_class::<StandardPolicy>(class) };
            assert!(!ptr.is_null(), "setup allocation failed");
            blocks.push(ptr);
        }

        let target_block = blocks[0];
        let target_addr = target_block.addr();
        let expected_page_idx = (target_addr >> PAGE_SHIFT) & (PAGES_PER_SEGMENT - 1);

        // Locate the target page and parent segment through `full_pages` so
        // `target_seg` retains full segment provenance under Miri/ADR 0012.
        let mut depth = 0usize;
        let mut found = None;
        let mut curr = alloc.full_pages[class];
        while let Some(page_ptr) = curr {
            depth += 1;
            let page = page_ptr.as_ptr();
            // SAFETY: `page` is a live node of `alloc.full_pages[class]`.
            let seg = unsafe { Page::parent_segment_of(page) };
            // SAFETY: `page` belongs to `seg` and has a valid non-zero index.
            let page_idx = unsafe { (*page).index_in_segment() };
            // SAFETY: `seg` is live and `page_idx` is in `1..PAGES_PER_SEGMENT`.
            let page_start = unsafe { Page::page_start_in_segment(seg, page_idx) }.addr();
            if target_addr >= page_start && target_addr < page_start + ALLOC_PAGE_BYTES {
                assert_eq!(page_idx, expected_page_idx);
                found = Some((depth, seg, page_idx));
                break;
            }
            // SAFETY: `page` is a live node of `alloc.full_pages[class]`.
            curr = unsafe { (*page).next_page };
        }
        let (target_depth, target_seg, target_page_idx) =
            found.expect("target block's page must reside in full_pages[class]");
        assert!(
            target_depth >= 20,
            "target page must lie beyond the 16-page scan cap, got depth {target_depth}"
        );

        // Perform a genuine cross-thread free so the remote thread sets the
        // segment wake bit for `target_page_idx`.
        let send_ptr = SendPtr(target_block);
        let handle = std::thread::spawn(move || {
            let ptr = send_ptr;
            // SAFETY: `ptr.0` is live, exclusively owned, and freed once.
            unsafe { crate::thread_free::<StandardPolicy, Backend>(ptr.0) };
        });
        handle.join().expect("remote free thread panicked");

        assert_ne!(
            unsafe { Segment::remote_free_pages_mask(target_seg) } & (1_u64 << target_page_idx),
            0,
            "remote free must arm the segment wake bit"
        );

        let fresh_pages_before = alloc.fresh_pages;
        let fresh_segments_before = alloc.fresh_segments;

        // SAFETY: `alloc` is live, `class` is valid, and all owned pages use
        // `StandardPolicy`.
        let reclaimed = unsafe { alloc.alloc_cold::<StandardPolicy>(class) };
        assert_eq!(
            reclaimed, target_block,
            "alloc_cold must reclaim the remote-freed block from the deep full page"
        );
        assert_eq!(
            alloc.fresh_pages, fresh_pages_before,
            "wake-bit reclaim must not carve a fresh page"
        );
        assert_eq!(
            alloc.fresh_segments, fresh_segments_before,
            "wake-bit reclaim must not acquire a fresh segment"
        );
        assert_eq!(
            unsafe { Segment::remote_free_pages_mask(target_seg) } & (1_u64 << target_page_idx),
            0,
            "reclaiming the deep page must clear its wake bit"
        );

        // Free all blocks back and reclaim owned segments cleanly.
        for ptr in blocks {
            // SAFETY: each pointer is live once (`target_block` was returned
            // again as `reclaimed`) and freed once under the same policy/backend.
            unsafe { crate::thread_free::<StandardPolicy, Backend>(ptr) };
        }
        alloc.reclaim_owned_segments();
    }
}
