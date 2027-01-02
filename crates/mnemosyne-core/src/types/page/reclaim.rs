//! Page cross-thread free-list reclamation.
//!
//! These functions atomically drain a page's `thread_free` (cross-thread
//! deallocation) queue back into the page-local free list, validating the
//! drained chain; split from the page type definition by Separation of
//! Concerns.
//!
//! # Why these take a segment and index rather than `&mut Page`
//!
//! A `Page` lives inside its parent `Segment`'s `pages` array, and reclamation
//! needs both: the page's queue and the segment's cookie and occupancy mask.
//! Taking `&mut self` made those two accesses descend from *different*
//! pointers — the page borrow covers only the page's bytes, while the segment
//! pointer covers the whole mapping — so touching the segment invalidated the
//! page borrow. Miri reported it as UB two ways: a wildcard segment read that
//! would remove the strongly-protected `&mut Page` argument, and a failed
//! two-phase retag of a page borrow the segment access had already popped.
//!
//! Deriving the page pointer *from* the segment pointer instead gives every
//! access in this module one shared provenance, so no borrow can invalidate
//! another. That is also what makes the page argument redundant: the segment
//! and index determine it, and accepting it separately is what let the two
//! provenances diverge in the first place.

use crate::abort::abort_on_corruption;
use crate::types::page::assert_block_in_page;
use crate::types::{Page, Segment};

impl Page {
    /// Returns a pointer to `page_index`'s page, derived from `segment` so it
    /// shares the segment mapping's provenance.
    ///
    /// # Safety
    ///
    /// `segment` must be a valid segment header and `page_index` must be in
    /// range of its `pages` array.
    #[inline(always)]
    pub unsafe fn page_in_segment(segment: *mut Segment, page_index: usize) -> *mut Page {
        debug_assert!(page_index < crate::constants::PAGES_PER_SEGMENT);
        // SAFETY: the caller guarantees `segment` is a valid header and
        // `page_index` is in range, so the offset stays inside the `pages`
        // array and the pointer inherits the segment mapping's provenance.
        // Pointer arithmetic rather than `pages[page_index]`: the index comes
        // from page metadata or a masked address the compiler cannot bound, so
        // checked indexing would leave a `panic_bounds_check` branch on the
        // allocation path, where unwinding out of `GlobalAlloc` is undefined.
        unsafe { (&raw mut (*segment).pages).cast::<Page>().add(page_index) }
    }

    /// Atomically drains cross-thread frees into the page-local free list.
    ///
    /// Returns the number of blocks reclaimed.
    ///
    /// # Safety
    ///
    /// `segment` must be a valid parent segment header, `page_index` must be
    /// this page's in-range index in `segment.pages`, and the page must belong
    /// to the allocator context currently reconciling its metadata.
    #[inline]
    pub unsafe fn reclaim_thread_free_in_segment(
        segment: *mut Segment,
        page_index: usize,
        encrypted: bool,
        randomized: bool,
    ) -> usize {
        // SAFETY: forwarded from this function's contract — valid header, index
        // in range.
        let page = unsafe { Self::page_in_segment(segment, page_index) };

        if !unsafe { Segment::free_list_mode_matches(segment, encrypted) } {
            abort_on_corruption(
                "free-list mode mismatch: reclaim raw path does not match the segment",
            );
        }

        // Hot path: when the segment is not using encrypted free-list links, the
        // cookie is irrelevant and can be kept at zero to avoid the parent-segment
        // walk on the standard allocator path. The encrypted branch preserves the
        // original cookie contract exactly.
        let cookie = if encrypted {
            // SAFETY: `segment` is the valid parent header and `page_index` is in
            // range, satisfying `cookie_for_dynamic`'s contract. This read and every
            // page access below descend from the same `segment` pointer, so neither
            // invalidates the other.
            unsafe { Segment::cookie_for_dynamic(segment, encrypted, page_index) }
        } else {
            0
        };

        // Clear any armed remote-free wake bit *before* draining `thread_free`:
        // frees published before `take_remote_free_page` are observed by
        // `pop_all` below, and frees published after `pop_all` observe an empty
        // queue and re-arm the bit (zero lost wakes, zero stale bits). Checking
        // the relaxed snapshot first avoids an unnecessary RMW when clear.
        // SAFETY: `segment` is live and `page_index` is in range per contract.
        if (unsafe { Segment::remote_free_pages_mask(segment) } & (1_u64 << page_index)) != 0 {
            // SAFETY: same live segment and bounded index.
            let _ = unsafe { Segment::take_remote_free_page(segment, page_index) };
        }

        // SAFETY: `page` points at initialized page metadata inside `segment`.
        // The raw hot path remains valid only while the parent segment is still in
        // the unencrypted mode; if the metadata changed without going through the
        // dynamic path, this would bypass the XOR-encrypted node encoding.
        let reclaimed = if encrypted {
            unsafe { (*page).thread_free.pop_all(encrypted, cookie) }
        } else {
            unsafe { (*page).thread_free.pop_all_raw() }
        };
        let Some((block, count)) = reclaimed else {
            return 0;
        };

        // Any reclaimed remote-freed block may hold dirty bytes, and a page
        // later moved to `empty_pages` cannot rely on bump-count heuristics to
        // prove cleanliness across shared TLS policies or non-resetting backends.
        // Multi-page medium slabs span `(*page).page_span` contiguous pages.
        // SAFETY: `segment` and `page` are exclusively reconciled by the owner
        // per contract; `page_index` is in `0..PAGES_PER_SEGMENT`.
        let span = usize::from(unsafe { (*page).page_span }).max(1);
        let span_end = page_index
            .saturating_add(span)
            .min(crate::constants::PAGES_PER_SEGMENT);
        if page_index > 0 {
            let mut clear_mask = 0_u32;
            let mut idx = page_index;
            while idx < span_end {
                clear_mask |= 1_u32 << idx;
                idx += 1;
            }
            unsafe {
                (*segment).page_zeroed_mask &= !clear_mask;
            }
        }

        // SAFETY: as above.
        let alloc_count = unsafe { (*page).alloc_count } as usize;
        if count > alloc_count {
            abort_on_corruption(
                "reclaimed cross-thread free count exceeds the page's live allocations",
            );
        }
        // SAFETY: `segment`/`page_index` are the caller-provided valid parent
        // header and in-range index; `count <= alloc_count` was just checked, so
        // the subtraction does not underflow. Reuse the already-provenanced page
        // pointer and the just-read `alloc_count` to avoid re-deriving the page
        // and re-reading the same metadata while we update the occupancy bit.
        let new_count = alloc_count - count;
        let new_count_u32 = u32::try_from(new_count).unwrap_or_else(|_| {
            abort_on_corruption("reclaimed cross-thread free drained past u32 alloc_count range");
        });
        unsafe {
            Self::update_alloc_count_in_segment(
                segment,
                page,
                page_index,
                alloc_count as u32,
                new_count_u32,
            )
        };

        // SAFETY: as above.
        let block_size = unsafe { (*page).block_size }.as_usize();
        let page_start = (segment as usize) + (page_index << crate::constants::PAGE_SHIFT);
        let page_end = page_start + (span_end - page_index) * crate::constants::ALLOC_PAGE_BYTES;

        let mut last = block;
        let first_addr = last.as_ptr() as usize;
        assert_block_in_page(
            first_addr,
            block_size,
            page_start,
            page_end,
            "reclaimed cross-thread free chain head is outside its page or misaligned",
        );

        let mut visited = 1;
        // SAFETY: `last` starts at the validated `block` head and each loop
        // iteration only advances to a `node` that is re-validated below to lie
        // within the page and be `MIN_BLOCK_SIZE`-aligned, so every
        // `last.as_ptr()` deref reads a valid, aligned `Block` taken from this
        // page's thread-free chain.
        while let Some(node) = if encrypted {
            unsafe { (*last.as_ptr()).get_next_dynamic(encrypted, cookie) }
        } else {
            // SAFETY: the segment mode check above committed this page to the raw
            // free-list path, so the next pointer is the unencoded representation and
            // the cookie does not need to be consulted for traversal.
            unsafe { (*last.as_ptr()).get_next_raw() }
        } {
            visited += 1;
            if visited > count {
                abort_on_corruption(
                    "reclaimed cross-thread free chain is longer than its counted length",
                );
            }
            let node_addr = node.as_ptr() as usize;
            assert_block_in_page(
                node_addr,
                block_size,
                page_start,
                page_end,
                "reclaimed cross-thread free node is outside its page or misaligned",
            );
            last = node;
        }
        if visited != count {
            abort_on_corruption(
                "reclaimed cross-thread free chain is shorter than its counted length",
            );
        }

        // SAFETY: `page` is valid initialized page metadata; `last` is the
        // validated tail node of the drained chain (in bounds of the page and
        // aligned), so splicing the existing free list onto it is a valid,
        // owner-exclusive write of a `Block` this thread now owns.
        unsafe {
            let randomized = randomized || (*page).secondary_free.is_some();
            let (existing, use_secondary) = Page::choose_free_head(page, new_count, randomized);
            if existing.is_none() {
                if use_secondary {
                    (*page).secondary_free = Some(block);
                } else {
                    (*page).free = Some(block);
                }
            } else {
                (*last.as_ptr()).set_next_dynamic(existing, encrypted, cookie);
                if use_secondary {
                    (*page).secondary_free = Some(block);
                } else {
                    (*page).free = Some(block);
                }
            }
        }
        count
    }

    /// Drains cross-thread frees only when the page-local queue is currently
    /// non-empty.
    ///
    /// This keeps sweep-style callers from issuing an atomic `pop_all` for
    /// pages that have no remote frees while preserving the same reclamation
    /// logic when the queue is populated.
    ///
    /// # Safety
    ///
    /// Carries [`Page::reclaim_thread_free_in_segment`]'s contract unchanged.
    #[inline]
    pub unsafe fn reclaim_thread_free_if_present_in_segment(
        segment: *mut Segment,
        page_index: usize,
        encrypted: bool,
    ) -> usize {
        // SAFETY: forwarded from this function's contract.
        let page = unsafe { Self::page_in_segment(segment, page_index) };
        let randomized = unsafe { (*page).secondary_free.is_some() };
        unsafe {
            Self::reclaim_thread_free_if_present_in_segment_with_randomized(
                segment, page_index, encrypted, randomized,
            )
        }
    }

    /// Drains a page's remote-free queue when present while preserving the
    /// caller's random-preserve choice for the page-local free list.
    ///
    /// This is the idle/decay fast path: the queue only needs a single empty
    /// check, but the re-merge into the page-local free list must still keep the
    /// page's randomized ordering if the policy or the active secondary list
    /// requires it.
    ///
    /// # Safety
    /// `segment` must point at a live segment and `page_index` must be one of
    /// its pages. `encrypted` must equal the segment's recorded free-list mode
    /// -- a mismatch aborts rather than encoding a link the owner cannot
    /// decode (ADR 0001). `randomized` only selects an ordering and cannot
    /// make a valid link invalid.
    #[inline]
    pub unsafe fn reclaim_thread_free_if_present_in_segment_with_randomized(
        segment: *mut Segment,
        page_index: usize,
        encrypted: bool,
        randomized: bool,
    ) -> usize {
        // SAFETY: forwarded from this function's contract.
        let page = unsafe { Self::page_in_segment(segment, page_index) };
        if !unsafe { Segment::free_list_mode_matches(segment, encrypted) } {
            abort_on_corruption(
                "free-list mode mismatch: reclaim raw path does not match the segment",
            );
        }
        // SAFETY: `page` points at initialized page metadata inside `segment`.
        if unsafe { (*page).thread_free.is_empty() } {
            return 0;
        }
        // SAFETY: preconditions forwarded unchanged.
        unsafe { Self::reclaim_thread_free_in_segment(segment, page_index, encrypted, randomized) }
    }

    /// Drains cross-thread frees only when the page-local queue is currently
    /// non-empty.
    ///
    /// Non-generic: the `_for_policy` name was historical; no policy const is
    /// consumed in the body — encoding mode and randomization come from the
    /// segment's own metadata, not from `P`. Removing the type parameter
    /// eliminates unnecessary monomorphization at every call site.
    ///
    /// # Safety
    /// Carries [`Page::reclaim_thread_free_if_present_in_segment`]'s contract
    /// unchanged.
    #[inline]
    pub unsafe fn reclaim_thread_free_if_present_for_policy(
        segment: *mut Segment,
        page_index: usize,
    ) -> usize {
        // SAFETY: forwarded from the caller's contract — the segment and page
        // remain live, and only the page's recorded mode decides how its
        // remote-free chain is encoded.
        let page = unsafe { Self::page_in_segment(segment, page_index) };
        let encrypted = unsafe { Segment::free_list_encrypted(segment) };
        let randomized = unsafe { (*page).secondary_free.is_some() };
        unsafe {
            Self::reclaim_thread_free_if_present_in_segment_with_randomized(
                segment, page_index, encrypted, randomized,
            )
        }
    }

    /// Policy-typed wrapper over [`Page::reclaim_thread_free_in_segment`].
    ///
    /// Non-generic: see [`Self::reclaim_thread_free_if_present_for_policy`] for
    /// the rationale. The `P` type parameter was removed because no policy const
    /// is used in the body.
    ///
    /// # Safety
    ///
    /// Carries [`Page::reclaim_thread_free_in_segment`]'s contract unchanged.
    #[inline]
    pub unsafe fn reclaim_thread_free_for_policy(
        segment: *mut Segment,
        page_index: usize,
    ) -> usize {
        // SAFETY: `segment` is a live, initialized segment per the caller's contract;
        // `page_in_segment` projects to its page array at an in-range index.
        let page = unsafe { Self::page_in_segment(segment, page_index) };
        // SAFETY: `segment` is live; `free_list_encrypted` reads only its
        // initialization-time mode bit.
        let encrypted = unsafe { Segment::free_list_encrypted(segment) };
        // SAFETY: `page` is the live page projected above; `secondary_free` is an
        // initialized field for every allocated page.
        let randomized = unsafe { (*page).secondary_free.is_some() };
        // SAFETY: forwarded from the caller's contract.
        unsafe { Self::reclaim_thread_free_in_segment(segment, page_index, encrypted, randomized) }
    }
}
