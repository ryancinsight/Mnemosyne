//! Medium multi-page slab allocation, caching, and reclamation (64 KiB..=512 KiB).
//!
//! Each medium run spans `1..=MAX_MEDIUM_RUN_PAGES` contiguous 64 KiB user
//! pages inside a standard 2 MiB [`Segment`]. The head page carries:
//! - `list_state = 4` (`MediumLive`) while owned by a caller or `5`
//!   (`MediumFree`) while linked in `ThreadAllocator::medium_free_runs[span - 1]`.
//! - `page_span = span as u8`.
//! - `block_size = BlockBytes::new((span * ALLOC_PAGE_BYTES) as u32)`.
//! - `alloc_count = 1` when live, `0` when cached.
//!
//! Tail pages in `start + 1 .. start + span` carry `page_span = 0`,
//! `block_size = 0`, `list_state = 0`, and their bit set in
//! `Segment::medium_page_mask` so orphan adoption and defragmentation sweeps
//! never hand them out to small size classes.

use crate::local_alloc::ThreadAllocator;
use crate::validation::poison_freed_bytes;
use core::ffi::c_void;
use core::ptr::NonNull;
use mnemosyne_arena::{HasSegmentPool, allocate_segment};
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, MAX_MEDIUM_RUN_PAGES, PAGES_PER_SEGMENT};
use mnemosyne_core::policy::AllocPolicy;
use mnemosyne_core::quantity::BlockBytes;
use mnemosyne_core::types::{Block, Page, Segment};

/// `Page::list_state` value for a live medium multi-page slab run head.
pub(crate) const MEDIUM_LIST_LIVE: u8 = 4;
/// `Page::list_state` value for a cached free medium multi-page slab run head.
pub(crate) const MEDIUM_LIST_FREE: u8 = 5;

#[inline(always)]
pub(crate) const fn page_range_mask(start: usize, end: usize) -> u32 {
    let mut mask = 0_u32;
    let mut i = start;
    while i < end {
        mask |= 1_u32 << i;
        i += 1;
    }
    mask
}

/// Returns `true` when `[start, start + span)` is a valid medium slab run
/// inside user pages `1..PAGES_PER_SEGMENT`.
#[inline(always)]
pub(crate) const fn valid_medium_run(start: usize, span: usize) -> bool {
    start > 0
        && span > 0
        && span <= MAX_MEDIUM_RUN_PAGES
        && match start.checked_add(span) {
            Some(end) => end <= PAGES_PER_SEGMENT,
            None => false,
        }
}

/// Finds the first contiguous run of `span` free user pages in `segment`
/// starting at or after `min_start`.
///
/// # Safety
///
/// `segment` must be a live segment exclusively owned by the calling allocator.
#[inline]
unsafe fn find_contiguous_run(
    segment: *mut Segment,
    span: usize,
    min_start: usize,
) -> Option<usize> {
    if span == 0 || span > MAX_MEDIUM_RUN_PAGES || min_start == 0 {
        return None;
    }
    let last_start = PAGES_PER_SEGMENT.checked_sub(span)?;
    if min_start > last_start {
        return None;
    }
    // SAFETY: caller exclusively owns `segment`.
    let busy = unsafe {
        (*segment).page_occupied_mask | (*segment).page_linked_mask | (*segment).medium_page_mask
    };
    let mut start = min_start;
    while start <= last_start {
        let mask = page_range_mask(start, start + span);
        if (busy & mask) == 0 {
            return Some(start);
        }
        start += 1;
    }
    None
}

/// Recommits any reset/decommitted pages inside `[start, start + span)`,
/// coalescing contiguous reset subranges into minimal `B::commit` calls.
///
/// # Safety
///
/// `segment` must be exclusively controlled and `[start, start + span)` must
/// lie in `1..PAGES_PER_SEGMENT`.
#[inline]
unsafe fn recommit_reset_subranges<B: HasSegmentPool>(
    segment: *mut Segment,
    start: usize,
    span: usize,
) -> bool {
    let run_mask = page_range_mask(start, start + span);
    // SAFETY: caller exclusively controls `segment`.
    let reset_bits = unsafe { (*segment).page_reset_mask } & run_mask;
    if reset_bits == 0 {
        return true;
    }
    if B::SUPPORTS_DECOMMIT {
        let mut sub_start: Option<usize> = None;
        for idx in start..(start + span) {
            let is_reset = (reset_bits & (1_u32 << idx)) != 0;
            if is_reset {
                if sub_start.is_none() {
                    sub_start = Some(idx);
                }
            } else if let Some(s) = sub_start.take() {
                let bytes = (idx - s) * ALLOC_PAGE_BYTES;
                // SAFETY: `[s, idx)` lies within `segment`'s user pages.
                let ptr = unsafe { Page::page_start_in_segment(segment, s) };
                if !unsafe { B::commit(ptr, bytes) } {
                    return false;
                }
            }
        }
        if let Some(s) = sub_start {
            let end = start + span;
            let bytes = (end - s) * ALLOC_PAGE_BYTES;
            // SAFETY: `[s, end)` lies within `segment`'s user pages.
            let ptr = unsafe { Page::page_start_in_segment(segment, s) };
            if !unsafe { B::commit(ptr, bytes) } {
                return false;
            }
        }
        // SAFETY: all reset subranges succeeded in `B::commit`.
        unsafe {
            if B::DECOMMIT_ZEROES_ON_RECOMMIT {
                (*segment).page_zeroed_mask |= reset_bits;
            } else {
                (*segment).page_zeroed_mask &= !reset_bits;
            }
            (*segment).page_reset_mask &= !reset_bits;
        }
    } else {
        // Backends without explicit recommit fault pages back in on write.
        // SAFETY: caller exclusively controls `segment`.
        unsafe {
            (*segment).page_reset_mask &= !reset_bits;
        }
    }
    true
}

/// Initializes a freshly claimed or reused run `[start, start + span)` as
/// `MediumLive`, recommits reset pages, applies zeroing/poisoning policy, and
/// returns the page-aligned user pointer.
///
/// # Safety
///
/// `segment` must be exclusively owned by the caller with all pages in
/// `start..start + span` unallocated (or unlinked from `medium_free_runs`).
#[inline]
unsafe fn activate_medium_run<B: HasSegmentPool, P: AllocPolicy, const ZEROED: bool>(
    segment: *mut Segment,
    start: usize,
    span: usize,
) -> *mut u8 {
    // SAFETY: caller exclusively owns `segment` and `[start, start + span)`.
    if !unsafe { recommit_reset_subranges::<B>(segment, start, span) } {
        return core::ptr::null_mut();
    }
    let run_mask = page_range_mask(start, start + span);
    let run_bytes = span * ALLOC_PAGE_BYTES;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "span <= MAX_MEDIUM_RUN_PAGES (8) and start < PAGES_PER_SEGMENT (32)"
    )]
    let (start_u8, span_u8, block_bytes) =
        (start as u8, span as u8, BlockBytes::new(run_bytes as u32));
    // SAFETY: `start` is in `1..PAGES_PER_SEGMENT` and caller exclusively owns
    // `segment`.
    let run_ptr = unsafe { Page::page_start_in_segment(segment, start) };
    // SAFETY: caller exclusively owns `segment` and every page in the run.
    unsafe {
        let all_zeroed = ((*segment).page_zeroed_mask & run_mask) == run_mask;
        if ZEROED || P::ZERO_INITIALIZE {
            if !all_zeroed {
                core::ptr::write_bytes(run_ptr, 0, run_bytes);
            }
        } else if P::ENABLE_POISONING {
            core::ptr::write_bytes(run_ptr, P::POISON_ALLOC_BYTE, run_bytes);
        } else if P::ENABLE_FREE_LIST_ENCRYPTION {
            Block::clear_free_canary(run_ptr.cast::<Block>());
        }
        // User is about to dirty the run.
        (*segment).page_zeroed_mask &= !run_mask;
        (*segment).medium_page_mask |= run_mask;
        (*segment).page_occupied_mask |= 1_u32 << start;
        (*segment).page_occupied_mask &= !(run_mask & !(1_u32 << start));
        (*segment).page_linked_mask &= !run_mask;

        let head = Page::page_in_segment(segment, start);
        (*head).page_index = start_u8;
        (*head).page_span = span_u8;
        (*head).block_size = block_bytes;
        (*head).alloc_count = 1;
        (*head).list_state = MEDIUM_LIST_LIVE;
        (*head).free = None;
        (*head).secondary_free = None;
        (*head).initialized_blocks = 0;
        (*head).prev_page = None;
        (*head).next_page = None;

        for idx in (start + 1)..(start + span) {
            let tail = Page::page_in_segment(segment, idx);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "idx < PAGES_PER_SEGMENT (32)"
            )]
            {
                (*tail).page_index = idx as u8;
            }
            (*tail).page_span = 0;
            (*tail).block_size = BlockBytes::ZERO;
            (*tail).alloc_count = 0;
            (*tail).list_state = 0;
            (*tail).free = None;
            (*tail).secondary_free = None;
            (*tail).initialized_blocks = 0;
            (*tail).prev_page = None;
            (*tail).next_page = None;
        }
    }
    run_ptr
}

impl<B: HasSegmentPool> ThreadAllocator<B> {
    /// Links a free medium run head page (`list_state = 5`) into
    /// `self.medium_free_runs[span - 1]`.
    ///
    /// # Safety
    ///
    /// `page_ptr` must be an unlinked medium run head page in an exclusively
    /// owned `segment`, with `1 <= (*page_ptr).page_span <= MAX_MEDIUM_RUN_PAGES`.
    #[inline]
    pub(crate) unsafe fn push_medium_free_run(
        &mut self,
        segment: *mut Segment,
        page_ptr: NonNull<Page>,
        page_index: usize,
        span: usize,
    ) {
        debug_assert!((1..=MAX_MEDIUM_RUN_PAGES).contains(&span));
        let slot = &mut self.medium_free_runs[span - 1];
        let old_head = *slot;
        // SAFETY: `self` exclusively owns `segment` and `page_ptr`.
        unsafe {
            let page = page_ptr.as_ptr();
            (*page).list_state = MEDIUM_LIST_FREE;
            (*page).alloc_count = 0;
            (*page).free = None;
            (*page).prev_page = None;
            (*page).next_page = old_head;
            if let Some(head) = old_head {
                (*head.as_ptr()).prev_page = Some(page_ptr);
            }
            *slot = Some(page_ptr);
            (*segment).page_linked_mask |= 1_u32 << page_index;
        }
    }

    /// Unlinks a free medium run head page from `self.medium_free_runs[span - 1]`.
    ///
    /// # Safety
    ///
    /// `page` must currently be linked in `self.medium_free_runs[span - 1]` and
    /// belong to an exclusively owned `segment`.
    #[inline]
    pub(crate) unsafe fn unlink_medium_free_run(&mut self, page: *mut Page, span: usize) {
        debug_assert!((1..=MAX_MEDIUM_RUN_PAGES).contains(&span));
        // SAFETY: caller exclusively owns `page` and its segment.
        unsafe {
            let prev = (*page).prev_page;
            let next = (*page).next_page;
            let seg = Page::parent_segment_of(page);
            let page_index = (*page).index_in_segment();
            if let Some(p) = prev {
                (*p.as_ptr()).next_page = next;
            } else {
                self.medium_free_runs[span - 1] = next;
            }
            if let Some(n) = next {
                (*n.as_ptr()).prev_page = prev;
            }
            (*page).prev_page = None;
            (*page).next_page = None;
            (*page).list_state = 0;
            (*seg).page_linked_mask &= !(1_u32 << page_index);
        }
    }

    /// Allocates a contiguous medium slab of `span_pages` (1..=`MAX_MEDIUM_RUN_PAGES`)
    /// 64 KiB pages.
    ///
    /// Search order: cached free run -> bump `current_segment` -> scan owned
    /// segments -> fresh segment from `allocate_segment::<B>()`.
    ///
    /// # Safety
    ///
    /// Caller must hold exclusive access to `self` in a non-reentrant state;
    /// `owner_slot_ptr` must carry full `LocalAllocatorSlot` provenance (or be
    /// null when called standalone).
    #[inline]
    pub(crate) unsafe fn alloc_medium_run<P: AllocPolicy, const ZEROED: bool>(
        &mut self,
        span_pages: usize,
        owner_slot_ptr: *mut c_void,
    ) -> *mut u8 {
        if span_pages == 0 || span_pages > MAX_MEDIUM_RUN_PAGES {
            return core::ptr::null_mut();
        }

        // 1. Reuse an exact-span cached free medium run.
        if let Some(page_nn) = self.medium_free_runs[span_pages - 1] {
            let page = page_nn.as_ptr();
            // SAFETY: `page` is linked in `self.medium_free_runs[span_pages - 1]`.
            unsafe {
                let seg = Page::parent_segment_of(page);
                let start = (*page).index_in_segment();
                self.unlink_medium_free_run(page, span_pages);
                let ptr = activate_medium_run::<B, P, ZEROED>(seg, start, span_pages);
                if ptr.is_null() {
                    self.push_medium_free_run(seg, page_nn, start, span_pages);
                }
                return ptr;
            }
        }

        // 1b. Reclaim remote-freed medium slab runs across owned segments so
        // cross-thread frees are reused before bumping or mapping new segments.
        let mut remote_curr = self.owned_segments_head;
        while !remote_curr.is_null() {
            // SAFETY: `remote_curr` walks this allocator's owned segment chain.
            let next = unsafe { (*remote_curr).next_owned_segment };
            #[expect(
                clippy::cast_possible_truncation,
                reason = "PAGES_PER_SEGMENT is 32 so page wake bits occupy the low 32 bits"
            )]
            let mut remote_medium = unsafe {
                ((Segment::remote_free_pages_mask(remote_curr) as u32)
                    & (*remote_curr).medium_page_mask)
                    & !1_u32
            };
            while remote_medium != 0 {
                let page_index = remote_medium.trailing_zeros() as usize;
                remote_medium &= remote_medium - 1;
                // SAFETY: `remote_curr` is exclusively owned and `page_index` is in `1..32`.
                unsafe {
                    let page = Page::page_in_segment(remote_curr, page_index);
                    if (*page).list_state != MEDIUM_LIST_LIVE {
                        continue;
                    }
                    let encrypted = Segment::free_list_encrypted(remote_curr);
                    let reclaimed = Page::reclaim_thread_free_in_segment(
                        remote_curr,
                        page_index,
                        encrypted,
                        false,
                    );
                    if reclaimed == 0 {
                        continue;
                    }
                    self.record_cross_thread_reclaimed(reclaimed);
                    let s = usize::from((*page).page_span);
                    if (*page).alloc_count == 0 && valid_medium_run(page_index, s) {
                        let run_mask = page_range_mask(page_index, page_index + s);
                        (*remote_curr).page_occupied_mask &= !run_mask;
                        (*remote_curr).page_zeroed_mask &= !run_mask;
                        (*page).free = None;
                        (*page).secondary_free = None;
                        if s == span_pages {
                            let ptr =
                                activate_medium_run::<B, P, ZEROED>(remote_curr, page_index, s);
                            if !ptr.is_null() {
                                self.record_defrag_operation(true);
                                return ptr;
                            }
                        }
                        self.push_medium_free_run(
                            remote_curr,
                            NonNull::new_unchecked(page),
                            page_index,
                            s,
                        );
                    }
                }
            }
            remote_curr = next;
        }

        // 2. Bump from `current_segment` when room remains.
        if let Some(curr_nn) = self.current_segment {
            let seg = curr_nn.as_ptr();
            if let Some(start) = self
                .next_page_index
                .checked_add(span_pages)
                .filter(|&end| end <= PAGES_PER_SEGMENT)
                .map(|_| self.next_page_index)
            {
                let mask = page_range_mask(start, start + span_pages);
                // SAFETY: `self` exclusively owns `seg`.
                let busy = unsafe {
                    (*seg).page_occupied_mask | (*seg).page_linked_mask | (*seg).medium_page_mask
                };
                if (busy & mask) == 0 {
                    // SAFETY: `start..start + span_pages` is free in `seg`.
                    let ptr =
                        unsafe { activate_medium_run::<B, P, ZEROED>(seg, start, span_pages) };
                    if !ptr.is_null() {
                        self.next_page_index = start + span_pages;
                        self.fresh_pages += span_pages;
                    }
                    return ptr;
                }
            }
        }

        // 3. Scan owned non-current segments for a contiguous hole.
        let mut curr = self.owned_segments_head;
        while !curr.is_null() {
            // SAFETY: `curr` walks this allocator's owned chain.
            let next = unsafe { (*curr).next_owned_segment };
            if !self.is_current_segment(curr)
                && let Some(start) = unsafe { find_contiguous_run(curr, span_pages, 1) }
            {
                // SAFETY: `start..start + span_pages` is free in `curr`.
                let ptr = unsafe { activate_medium_run::<B, P, ZEROED>(curr, start, span_pages) };
                if !ptr.is_null() {
                    self.fresh_pages += span_pages;
                }
                return ptr;
            }
            curr = next;
        }

        // 4. Acquire a fresh free segment (never an orphan with live pages).
        // SAFETY: `allocate_segment` returns a fresh/pooled empty segment.
        let Some(seg_ptr) = (unsafe { allocate_segment::<B>() }) else {
            return core::ptr::null_mut();
        };
        self.fresh_segments += 1;
        // SAFETY: `seg_ptr` is exclusively owned and freshly initialized.
        unsafe {
            self.push_owned_segment_dynamic(
                seg_ptr,
                P::ENABLE_FREE_LIST_ENCRYPTION,
                owner_slot_ptr,
            );
            self.set_current_segment(Some(NonNull::new_unchecked(seg_ptr)));
            self.next_page_index = 1;
            let ptr = activate_medium_run::<B, P, ZEROED>(seg_ptr, 1, span_pages);
            if !ptr.is_null() {
                self.next_page_index = 1 + span_pages;
                self.fresh_pages += span_pages;
            }
            ptr
        }
    }
}

/// Cold free path for a medium multi-page slab allocation.
///
/// # Safety
///
/// `ptr`, `segment`, `page_ptr`, and `page_index` must locate the head page of
/// a live medium run whose `block_size` equals `span * ALLOC_PAGE_BYTES`.
#[cold]
#[inline(never)]
pub(crate) unsafe fn free_medium_run<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + crate::LocalAllocatorSelector<B>,
>(
    ptr: *mut u8,
    segment: *mut Segment,
    page_ptr: *mut Page,
    page_index: usize,
    block_size: usize,
) {
    // SAFETY: `page_ptr` is the live medium run head page.
    let (span, list_state) = unsafe { ((*page_ptr).page_span as usize, (*page_ptr).list_state) };
    if list_state != MEDIUM_LIST_LIVE || !valid_medium_run(page_index, span) {
        mnemosyne_core::abort::abort_on_corruption("free: invalid medium slab metadata");
    }
    // SAFETY: `segment` is a live initialized segment header.
    let owner = unsafe { Segment::owner(segment) };
    // SAFETY: `segment` is a live initialized segment header.
    let encrypted = unsafe { Segment::free_list_encrypted(segment) };
    let caller_allocator = B::get_allocator_ptr_raw_for_policy::<P>();
    // SAFETY: reads ownership metadata via raw-pointer projections.
    let (is_owner, owner_allocator) =
        unsafe { crate::free_helpers::resolve_owner_slot(segment, owner, caller_allocator) };

    if is_owner
        && !owner_allocator.is_null()
        // SAFETY: `owner_allocator` is a non-null thread-owned slot for this thread.
        && !unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::is_allocating(owner_allocator) }
    {
        // SAFETY: owner thread and re-entrancy gate is clear.
        unsafe {
            crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(owner_allocator, true);
        }
        // SAFETY: `owner_allocator` is exclusively held while `is_allocating` is true.
        let alloc =
            unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::allocator_mut(owner_allocator) };
        let run_mask = page_range_mask(page_index, page_index + span);
        // SAFETY: `page_ptr` is exclusively owned live medium head page.
        unsafe {
            if (*page_ptr).alloc_count != 1 {
                crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(owner_allocator, false);
                mnemosyne_core::abort::abort_on_corruption(
                    "free: medium slab double free (alloc_count != 1)",
                );
            }
            if P::ENABLE_POISONING {
                poison_freed_bytes::<P>(ptr, block_size);
            }
            (*segment).page_zeroed_mask &= !run_mask;
            (*segment).page_occupied_mask &= !run_mask;
            alloc.push_medium_free_run(segment, NonNull::new_unchecked(page_ptr), page_index, span);
            alloc.record_defrag_operation(true);
            crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(owner_allocator, false);
        }
        return;
    }

    // Remote / orphaned / re-entrant free: push onto `page.thread_free` and
    // ring the segment wake bit so the owner (or orphan sweep) reclaims it.
    let block = ptr.cast::<Block>();
    let cookie = if encrypted {
        // SAFETY: `segment` and `page_index` locate a live initialized key slot.
        unsafe { Segment::cookie_for_dynamic(segment, true, page_index) }
    } else {
        0
    };
    if encrypted && unsafe { Block::check_double_free(block, cookie) } {
        mnemosyne_core::abort::abort_on_corruption(
            "free: medium slab backward-edge canary intact (double free)",
        );
    }
    if P::ENABLE_POISONING {
        // SAFETY: `ptr` is the live medium slab block of `block_size` bytes.
        unsafe { poison_freed_bytes::<P>(ptr, block_size) };
    }
    if encrypted {
        // SAFETY: written after poisoning and before Release publication.
        unsafe { Block::write_free_canary(block, cookie) };
    }
    // SAFETY: `page_ptr` is the live head page; `thread_free` takes ownership.
    unsafe {
        let was_empty = (*page_ptr).thread_free.push_located_returning_was_empty(
            NonNull::new_unchecked(block),
            segment,
            page_index,
            encrypted,
        );
        if was_empty {
            let _ = Segment::mark_remote_free_page(segment, page_index);
        }
    }
}
