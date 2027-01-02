//! The classified free path: block, page, and segment bookkeeping.

use super::cold::thread_free_cold;
use crate::LocalAllocatorSelector;
use crate::free_helpers::resolve_owner_slot;
use crate::validation::poison_freed_bytes;
use core::ptr::NonNull;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::constants::ALLOC_PAGE_BYTES;
use mnemosyne_core::policy::AllocPolicy;
use mnemosyne_core::types::{Block, Page, Segment, locate_page, locate_segment};
/// Releases a non-null live allocation using an already-resolved mapping
/// `donor` (avoiding a second ADR 0012 registry lookup).
///
/// # Safety
///
/// `ptr` must be a non-null live allocation inside the mapping owned by
/// `donor`, carrying whole-block provenance per [`crate::thread_free`], and
/// `donor` must carry full mapping provenance covering `ptr`'s segment header
/// (or back-pointer slot for large/huge allocations).
#[inline(always)]
pub unsafe fn thread_free_with_donor<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>(
    ptr: *mut u8,
    donor: *mut u8,
) {
    let addr = ptr.addr();
    let segment = donor
        .with_addr(addr & !(mnemosyne_core::constants::SEGMENT_SIZE - 1))
        .cast::<Segment>();
    let page_index = (addr >> mnemosyne_core::constants::PAGE_SHIFT)
        & (mnemosyne_core::constants::PAGES_PER_SEGMENT - 1);
    // SAFETY: `donor` covers `ptr`'s registered mapping, yielding the live
    // header and bounded page index.
    unsafe { thread_free_located::<P, B, false>(ptr, segment, page_index) };
}

#[inline(always)]
pub(super) unsafe fn thread_free_classified<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const LAYOUT_PROVES_SMALL: bool,
>(
    ptr: *mut u8,
) {
    if ptr.is_null() {
        return;
    }

    // SAFETY: `ptr` was previously returned by this allocator, satisfying
    // `locate_segment`'s contract; it recovers the live segment header and the
    // bounded page index.
    let (segment, page_index) = unsafe { locate_segment(ptr) };
    // SAFETY: forwarded from `thread_free_classified`.
    unsafe { thread_free_located::<P, B, LAYOUT_PROVES_SMALL>(ptr, segment, page_index) };
}

#[inline(always)]
unsafe fn thread_free_located<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const LAYOUT_PROVES_SMALL: bool,
>(
    ptr: *mut u8,
    segment: *mut Segment,
    page_index: usize,
) {
    let ptr_val = ptr as usize;

    // SAFETY: `segment` and `page_index` were validated by `locate_segment`.
    // `locate_page` avoids retaining a reference-derived metadata tag across
    // the alloc/free boundary of the shared metadata-and-payload mapping.
    let page_ptr = unsafe { locate_page(segment, page_index) };
    if mnemosyne_prof::has_free_work(ptr.addr()) {
        unsafe { record_free_profile(ptr, segment, page_ptr, page_index) };
    }

    // `page_index == 0` short-circuits before the metadata read: page 0 is
    // never allocated from, so a zero index means `ptr` is segment-aligned and
    // the address `locate_segment` masked to is payload rather than a header.
    // Reading `block_size` from it would interpret user bytes as page metadata.
    // See `usable_size` for the full argument.
    let block_size = if !LAYOUT_PROVES_SMALL && page_index == 0 {
        0
    } else {
        // SAFETY: `page_index != 0` (or layout proves small), so `page_ptr`
        // points to initialized page metadata inside a live segment header.
        unsafe { (*page_ptr).block_size }.as_usize()
    };
    if block_size == 0 {
        // SAFETY: huge-allocation metadata layout — `segment` carries the full
        // mapping donor provenance for the slot preceding `ptr`.
        unsafe {
            crate::free_helpers::free_large_or_huge_raw_with_donor::<B>(
                segment.cast(),
                ptr,
                P::ENABLE_POISONING,
                P::POISON_FREE_BYTE,
            );
        }
        #[cfg(feature = "dealloc-probe")]
        crate::dealloc_counters::record(crate::dealloc_counters::DeallocPath::HugeClassifier);
        return;
    }
    if !LAYOUT_PROVES_SMALL && block_size > mnemosyne_core::constants::MAX_SMALL_ALLOC_SIZE {
        // SAFETY: `page_ptr` is the head page of a live medium slab run.
        unsafe {
            crate::local_alloc::medium::free_medium_run::<P, B>(
                ptr, segment, page_ptr, page_index, block_size,
            );
        }
        return;
    }

    // SAFETY: `page_ptr` is the live page metadata `locate_page` recovered for
    // `ptr`'s segment and index; `block_size` is written once at page
    // initialization and only read here.
    debug_assert_eq!(
        (ptr_val & (ALLOC_PAGE_BYTES - 1)) % unsafe { (*page_ptr).block_size.as_usize() },
        0,
        "small free ptr must be aligned to the page's block stride"
    );

    // Record per-size-class dealloc telemetry before poison overwrites the block.
    // `Page::size_class` is cached once at page initialization, avoiding a
    // hot-path `size_to_class_nonzero` lookup.
    {
        // SAFETY: `page_ptr` is a live small page (`LAYOUT_PROVES_SMALL` or
        // `page_index > 0 && !block_size.is_zero()`); `setup_and_activate_page_dynamic`
        // writes `block_size` and `size_class` once per activation before
        // publishing the page, and neither changes while blocks are live.
        let class = unsafe { (*page_ptr).size_class }.index();
        debug_assert_eq!(
            Some(class),
            mnemosyne_core::size_class::size_to_class_nonzero(unsafe {
                (*page_ptr).block_size.as_usize()
            }),
            "small page size_class must match block_size"
        );
        crate::bin_stats::record_dealloc(class);
    }

    let block = ptr as *mut Block;
    // SAFETY: `segment` is the live mapping `locate_segment` recovered for `ptr`;
    // `owner` reads its ownership token, which is immutable while the segment
    // is mapped.
    let owner = unsafe { Segment::owner(segment) };
    let encrypted = unsafe { Segment::free_list_encrypted(segment) };

    // Resolve whether the caller owns this segment's allocator, using the shared
    // platform-specific logic (SSOT for the Windows same-thread cross-policy case).
    let caller_allocator = B::get_allocator_ptr_raw_for_policy::<P>();
    // SAFETY: `segment` is the live header from `locate_segment`; the helper
    // reads only ownership metadata through raw-pointer projections.
    let (is_owner, owner_allocator) =
        unsafe { resolve_owner_slot(segment, owner, caller_allocator) };

    if is_owner && !owner_allocator.is_null() {
        // Check the re-entrancy gate *before* reading page metadata or mutating
        // page-local free lists. While `is_allocating` is true, an outer frame
        // on this thread may hold `&Page`/`&mut Page` or cached `free` /
        // `alloc_count` locals, so re-entrant frees must always route through
        // the atomic `thread_free` stack in `thread_free_cold`.
        // SAFETY: the surrounding `is_owner && !owner_allocator.is_null()` was
        // just confirmed against `segment.owner`, so this is the current
        // thread's own live slot and no concurrent accessors exist.
        let is_allocating =
            unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::is_allocating(owner_allocator) };

        if !is_allocating {
            // SAFETY: `page_ptr` is live (above), this thread owns the segment,
            // and `!is_allocating` guarantees no outer borrow or cached local
            // state is live on this thread.
            let randomized = (P::RANDOMIZE_ALLOCATION && encrypted)
                || unsafe { (*page_ptr).secondary_free.is_some() };
            let page_alloc_count = unsafe { (*page_ptr).alloc_count };
            if page_alloc_count == 0 {
                mnemosyne_core::abort::abort_on_corruption(
                    "free: page has no live allocations (double free)",
                );
            }
            // SAFETY: `block` is a user pointer previously returned by the
            // allocator; non-nullness is the allocator invariant. Equality
            // with `page.free` is the double-free guard.
            if Some(unsafe { NonNull::new_unchecked(block) }) == unsafe { (*page_ptr).free }
                || (randomized
                    && Some(unsafe { NonNull::new_unchecked(block) })
                        == unsafe { (*page_ptr).secondary_free })
            {
                mnemosyne_core::abort::abort_on_corruption(
                    "free: block is the page free-list head (double free)",
                );
            }

            if unsafe { (*page_ptr).list_state } != 2 {
                // Page is active
                // Ask the segment, not the allocator. `is_current` is the owner's
                // own mirror of `current_segment`, maintained by
                // `set_current_segment`.
                // SAFETY: `is_owner` was confirmed above, so `segment` is this
                // thread's live, owned header.
                if page_alloc_count > 1 || unsafe { Segment::is_current(segment) } {
                    // SAFETY: `segment`/`page_index` locate this live, initialized,
                    // published parent header and its in-range key slot, satisfying
                    // both `cookie_for_dynamic` and `free_list_mode_matches`.
                    let cookie = if encrypted {
                        unsafe { Segment::cookie_for_dynamic(segment, true, page_index) }
                    } else {
                        debug_assert!(unsafe { Segment::free_list_mode_matches(segment, false) });
                        0
                    };
                    // Free in-place (either remains active, or is current segment).
                    // SAFETY: `block` is non-null by the alloc_count / page.free
                    // corruption guards above, `cookie` is `page`'s encryption
                    // cookie (`0` when `!encrypted`), and `page_alloc_count` is its
                    // live count (`>= 1`); the shared commit stays inside this
                    // owned page.
                    unsafe {
                        crate::free_helpers::commit_in_place_free_for_segment::<P>(
                            block,
                            page_ptr,
                            cookie,
                            encrypted,
                            page_alloc_count,
                            randomized,
                        )
                    };
                    #[cfg(feature = "dealloc-probe")]
                    crate::dealloc_counters::record(
                        crate::dealloc_counters::DeallocPath::InPlaceSmall,
                    );
                    return;
                } else {
                    // Page is not the current segment and this free empties it.
                    // SAFETY: `owner_allocator` is non-null and belongs to this thread
                    // (the `is_owner` branch), so flipping its TLS re-entrancy flag is
                    // a same-thread write on a slot that outlives this call.
                    unsafe {
                        crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(
                            owner_allocator,
                            true,
                        )
                    };
                    // Borrow only now: the gate was false and is now raised, so no
                    // other `&mut` to this cache is live.
                    // SAFETY: this thread's own slot (offset-0 invariant), gate
                    // checked and raised.
                    let alloc = unsafe {
                        crate::tls_slot::LocalAllocatorSlot::<B>::allocator_mut(owner_allocator)
                    };
                    // SAFETY: `block`/`page`/`segment`/`page_index` are the validated
                    // free-path inputs (guards above) with `alloc` the owning
                    // allocator — dispatch on the owning segment's mode.
                    let _became_empty = unsafe {
                        crate::free::do_local_free_for_segment::<P, B>(
                            alloc, block, page_ptr, segment, page_index, encrypted,
                        )
                    };
                    // SAFETY: `alloc` is the exclusively-borrowed owning allocator
                    // with `is_allocating` raised, the precondition of the cold sweep.
                    unsafe { alloc.record_defrag_operation(true) };
                    // SAFETY: matching clear for the same-thread re-entrancy gate.
                    unsafe {
                        crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(
                            owner_allocator,
                            false,
                        )
                    };
                    #[cfg(feature = "dealloc-probe")]
                    crate::dealloc_counters::record(
                        crate::dealloc_counters::DeallocPath::ActiveFreeLastBlock,
                    );
                    return;
                }
            } else {
                // Page is full, transitions to active (count > 1 is guaranteed since
                // max_blocks >= 8, so it never empties directly).
                // SAFETY: `owner_allocator` is non-null and belongs to this thread
                // (`is_owner` branch), so flipping its TLS re-entrancy flag is a
                // same-thread write on a slot that outlives this call.
                unsafe {
                    crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(owner_allocator, true)
                };
                // SAFETY: this thread's own slot (offset-0 invariant), gate checked
                // and raised so no other `&mut` to this cache is live.
                let alloc = unsafe {
                    crate::tls_slot::LocalAllocatorSlot::<B>::allocator_mut(owner_allocator)
                };
                // SAFETY: as above — validated free-path inputs and the owning
                // `alloc`, dispatching on the owning segment's mode.
                let _became_empty = unsafe {
                    crate::free::do_local_free_for_segment::<P, B>(
                        alloc, block, page_ptr, segment, page_index, encrypted,
                    )
                };
                // SAFETY: matching clear for the same-thread re-entrancy gate raised
                // above; `alloc` is no longer used after this point.
                unsafe {
                    crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(owner_allocator, false)
                };
                #[cfg(feature = "dealloc-probe")]
                crate::dealloc_counters::record(crate::dealloc_counters::DeallocPath::FullToActive);
                return;
            }
        }
    }

    let cookie = if encrypted {
        // SAFETY: `segment` and `page_index` identify the live initialized
        // segment and its key slot for this block.
        unsafe { Segment::cookie_for_dynamic(segment, true, page_index) }
    } else {
        0
    };
    if encrypted {
        // SAFETY: `block` is a live small block in `segment`/`page_index`
        // (minimum block size is 16 bytes); checking the backward-edge canary
        // before poisoning catches cross-thread and non-head double frees.
        if unsafe { Block::check_double_free(block, cookie) } {
            mnemosyne_core::abort::abort_on_corruption(
                "free: backward-edge canary intact (double free)",
            );
        }
    }
    if P::ENABLE_POISONING {
        // SAFETY: `ptr` is the live block being handed to the cold/remote free
        // path; poisoning `block_size` bytes stays inside the block before it
        // is published to the per-CPU cache or atomic `thread_free` stack.
        unsafe { poison_freed_bytes::<P>(ptr, (*page_ptr).block_size.as_usize()) };
    } else if encrypted {
        // SAFETY: owning segment is encrypted (`HardenedPolicy`); poison the
        // freed payload bytes before handing off to the cold/remote path even
        // when freed through a non-poisoning caller policy.
        unsafe {
            poison_freed_bytes::<mnemosyne_core::policy::HardenedPolicy>(
                ptr,
                (*page_ptr).block_size.as_usize(),
            )
        };
    }
    if encrypted {
        // SAFETY: written after poisoning and before `thread_free_cold`
        // publishes `block` with Release ordering.
        unsafe { Block::write_free_canary(block, cookie) };
    }
    // SAFETY: `block`/`page_ptr`/`segment`/`page_index` are the validated pair
    // located for `ptr` above (`page_index > 0`); the `#[cold]` helper handles
    // the cross-thread / re-entrant push path.
    unsafe { thread_free_cold::<B>(block, page_ptr, segment, page_index) };
}

#[cold]
#[inline(never)]
unsafe fn record_free_profile(
    ptr: *mut u8,
    segment: *mut mnemosyne_core::types::Segment,
    page: *const Page,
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
    // SAFETY: `page_index == 0 || block_size == 0` identifies a large/huge
    // allocation, and `segment` carries its full mapping donor provenance.
    let bytes = unsafe { crate::usable_size::huge_allocation_size_with_donor(segment.cast(), ptr) };
    mnemosyne_prof::on_free(
        ptr,
        mnemosyne_core::FreedExtent::Mapping(mnemosyne_core::HugeMappingBytes::new(bytes)),
    );
}
