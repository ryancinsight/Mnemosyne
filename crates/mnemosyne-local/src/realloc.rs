use crate::alloc::small_path_class;
use crate::free_helpers::resolve_owner_slot;
use crate::usable_size;
use crate::validation::{init_bytes, initialize_allocated_bytes, poison_bytes};
use crate::{LocalAllocatorSelector, ThreadAllocator, thread_alloc_layout, thread_free};
use core::alloc::Layout;
use core::ptr::NonNull;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::policy::AllocPolicy;
use mnemosyne_core::types::Segment;
use mnemosyne_core::types::{Block, locate_segment};

/// Non-generic SSOT for the in-place realloc byte-mutation step.
///
/// When `realloc_can_reuse` returns true, the block stays in place but the
/// delta region must be initialized (grow) or poisoned (shrink) per policy.
/// All policy flags are passed as plain booleans so this body compiles once
/// regardless of how many `(P, B)` pairs call `thread_realloc`.
///
/// # Safety
///
/// `ptr` must be a live allocation whose usable size covers `new_size`.
#[inline(always)]
unsafe fn realloc_delta_init(
    ptr: *mut u8,
    old_size: usize,
    new_size: usize,
    zero_init: bool,
    poison: bool,
    alloc_byte: u8,
    free_byte: u8,
) {
    if new_size > old_size {
        // Grow: initialize the newly accessible region.
        // SAFETY: `ptr.add(old_size)` is within the backing block (caller
        // contract: usable size >= new_size > old_size).
        let delta_ptr = unsafe { ptr.add(old_size) };
        let delta = new_size - old_size;
        unsafe { init_bytes(delta_ptr, delta, zero_init, poison, alloc_byte) };
    } else if new_size < old_size {
        // Shrink: poison the truncated tail.
        // SAFETY: `ptr.add(new_size)` through `old_size - new_size` bytes is
        // within the backing block (new_size < old_size <= usable size).
        let tail_ptr = unsafe { ptr.add(new_size) };
        let truncated = old_size - new_size;
        unsafe { poison_bytes(tail_ptr, truncated, poison, free_byte) };
    }
}

/// Whether a small reallocation can stay in its current size class.
///
/// True when `new_size` still fits in the block stride [`route`] chose for
/// `layout`. A layout that is not a small class has no class block to reuse.
///
/// [`route`]: mnemosyne_core::route()
#[inline(always)]
pub fn small_realloc_fits_existing_class(layout: Layout, new_size: usize) -> bool {
    // The existing block's stride is the class `route` chose. A request that
    // is not small has no class block to grow inside.
    match mnemosyne_core::route(layout).small_class() {
        Some(class) => new_size <= class.block_size(),
        None => false,
    }
}

/// Determines whether a reallocation can be served in-place without copying.
///
/// This is a **non-generic** helper: it uses only `mnemosyne_core::route` and
/// `usable_size` (both non-generic), so it compiles once and is shared across
/// every `(P, B)` monomorphization of `thread_realloc`, reducing the amount of
/// code specialized per policy.
///
/// Returns `true` when the existing block is large enough for `new_size` and
/// no copy is required.
///
/// # Safety
///
/// `ptr` must be a non-null allocation of `layout` returned by this allocator;
/// `usable_size(ptr)` reads the originating segment metadata.
#[inline]
unsafe fn realloc_can_reuse(ptr: *mut u8, layout: Layout, new_size: usize) -> bool {
    let old_route = mnemosyne_core::route(layout);
    let is_small = old_route.is_small();
    if new_size <= layout.size() {
        if is_small {
            // Small shrink: the existing class block already holds `new_size`;
            // reuse when the shrink stays within the half-capacity threshold
            // that prevents excessive block fragmentation.
            return new_size >= layout.size() / 2;
        }
        // A direct mapping must not stay in place for a small layout: free
        // would then take the small path on a huge block.
        let new_route = match Layout::from_size_align(new_size, layout.align()) {
            Ok(new_layout) => mnemosyne_core::route(new_layout),
            Err(_) => return false,
        };
        if new_route.is_small() {
            return false;
        }
        // Large/huge shrink: fast-path reuse for modest shrinks; page-rounded
        // comparison for larger ones.
        let new_adjusted = core::cmp::max(new_size, layout.align());
        if new_size >= layout.size() / 2 {
            return true;
        }
        // SAFETY: `ptr` is a live allocation per the caller's contract;
        // `usable_size` reads only segment/page metadata.
        let current_usable = unsafe { usable_size(ptr) };
        let page_size = mnemosyne_core::constants::ALLOC_PAGE_BYTES;
        let new_page_rounded = (new_adjusted + page_size - 1) & !(page_size - 1);
        new_page_rounded >= current_usable
    } else {
        // Grow: reuse in place if the allocation already has capacity.
        if let Some(class) = old_route.small_class() {
            new_size <= class.block_size()
        } else {
            // SAFETY: same contract as above.
            let current_usable = unsafe { usable_size(ptr) };
            new_size <= current_usable
        }
    }
}

/// Reallocates a memory block, optimizing performance and memory footprint by avoiding redundant
/// allocation-deallocation cycles, reusing existing size-class blocks in place, and reducing TLS
/// lookup overhead.
///
/// # Safety
///
/// Same contract as `GlobalAlloc::realloc`.
/// # Examples
///
/// ```
/// use core::alloc::Layout;
/// use mnemosyne_local::{thread_alloc_layout, thread_free, thread_realloc};
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
///
/// let layout = Layout::from_size_align(64, 8).expect("64/8 is a valid layout");
///
/// // SAFETY: `layout` describes the live allocation being resized, and the
/// // returned pointer replaces it — the old one must not be used or freed
/// // again once `thread_realloc` returns non-null.
/// unsafe {
///     let p = thread_alloc_layout::<StandardPolicy, Backend>(layout.size(), layout.align());
///     assert!(!p.is_null());
///     p.write_bytes(0x3C, layout.size());
///
///     let grown = thread_realloc::<StandardPolicy, Backend>(p, layout, 256);
///     assert!(!grown.is_null());
///
///     // Growing preserves every byte of the original contents.
///     for off in 0..layout.size() {
///         assert_eq!(*grown.add(off), 0x3C, "byte {off} did not survive the move");
///     }
///
///     thread_free::<StandardPolicy, Backend>(grown);
/// }
/// ```
#[inline]
pub unsafe fn thread_realloc<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>(
    ptr: *mut u8,
    layout: Layout,
    new_size: usize,
) -> *mut u8 {
    if !ptr.is_null() && new_size != 0 {
        if P::MAX_ALLOC_SIZE_LIMIT != 0 && new_size > P::MAX_ALLOC_SIZE_LIMIT {
            return core::ptr::null_mut();
        }
        // SAFETY: `ptr` is non-null and allocator-owned per the caller's
        // `# Safety` contract; `realloc_can_reuse` only reads metadata.
        let can_reuse = unsafe { realloc_can_reuse(ptr, layout, new_size) };

        if can_reuse {
            // SAFETY: `ptr` is non-null and its backing block covers `new_size`
            // (proven by `can_reuse`).
            unsafe {
                realloc_delta_init(
                    ptr,
                    layout.size(),
                    new_size,
                    P::ZERO_INITIALIZE,
                    P::ENABLE_POISONING,
                    P::POISON_ALLOC_BYTE,
                    P::POISON_FREE_BYTE,
                )
            };
            return ptr;
        }
    } else {
        if ptr.is_null() {
            if new_size == 0 {
                return core::ptr::null_mut();
            }
            // SAFETY: `new_size != 0` and `layout.align()` is a power of two
            // (valid Layout invariant); thread_alloc_layout's contract is met.
            return unsafe { thread_alloc_layout::<P, B>(new_size, layout.align()) };
        }
        // new_size == 0 && !ptr.is_null()
        // SAFETY: `ptr` is a live non-null allocation from this allocator;
        // thread_free's contract is met.
        unsafe { thread_free::<P, B>(ptr) };
        return core::ptr::null_mut();
    }

    let new_adjusted = core::cmp::max(new_size, layout.align());
    // Use the shared routing decision so the in-place small-realloc target class
    // honours the requested alignment. `size_to_class_nonzero(new_adjusted)`
    // alone could pick a class whose stride does not carry `align` (e.g. class
    // 224 for a 64-byte-aligned 200-byte request), yielding a misaligned block.
    // `None` falls through to the `thread_alloc_layout` path below, which routes
    // correctly (small or huge) for the alignment.
    let new_class = small_path_class(new_size, layout.align());

    // SAFETY: `ptr` is non-null and allocator-owned per the `# Safety`
    // contract, satisfying `locate_segment`'s precondition; it recovers the live
    // segment header and the bounded page index.
    let (segment, page_index) = unsafe { locate_segment(ptr) };

    // SAFETY: `segment`/`page_index` come from `locate_segment` on an
    // allocator-owned `ptr`, so the segment header is live and the index is in
    // bounds of its `pages` array. Keep this as a raw pointer until the old
    // block has been replaced: `alloc_class` may read the same segment while
    // selecting its fresh page, and an outstanding `&mut Page` would violate
    // Stacked Borrows before the replacement free begins.
    let page = unsafe { mnemosyne_core::types::Page::page_in_segment(segment, page_index) };
    // SAFETY: `page` is the live page recovered from the allocator-owned
    // segment and `block_size` is initialized for every allocated small block.
    let is_old_small = page_index > 0 && !unsafe { (*page).block_size }.is_zero();

    let mut new_ptr = core::ptr::null_mut();
    let mut local_free_done = false;
    let mut old_block_size = None;

    if is_old_small && let Some(class) = new_class {
        let slot_ptr = B::get_allocator_ptr_raw_for_policy::<P>();
        let owner = unsafe { Segment::owner(segment) };
        // SAFETY: `segment` is the live header from `locate_segment`; the platform
        // helper only reads ownership metadata through raw-pointer projections.
        let (is_owner, owner_slot) = unsafe { resolve_owner_slot(segment, owner, slot_ptr) };

        if is_owner && !owner_slot.is_null() {
            // SAFETY: `owner_slot` is the live allocator slot that owns this
            // segment, even when the caller uses a different policy slot for the
            // same thread. The holder of that slot remains the authoritative owner
            // for the segment-local free-list mutation below.
            if !unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::is_allocating(owner_slot) } {
                unsafe {
                    crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(owner_slot, true)
                };
                // SAFETY: gate was false and is now armed above; `owner_slot`
                // holds full `LocalAllocatorSlot` provenance and allocator is
                // at offset 0.
                let alloc = unsafe { &mut *(owner_slot as *mut ThreadAllocator<B>) };
                // SAFETY: `segment` owns the free-list encoding and per-page
                // randomization bit. Determine the owning TLS slot's policy
                // from `owner_slot` (NOT `page_randomized`, which may be `true`
                // on an adopted `SecurePolicy` orphan page owned by a
                // `StandardPolicy` slot) so destination allocations stay in
                // the owning slot's mode while frees preserve `page_randomized`.
                let encrypted = unsafe { Segment::free_list_encrypted(segment) };
                let page_randomized = unsafe { Segment::page_randomized(segment, page_index) };
                let same_policy_slot = core::ptr::eq(owner_slot, slot_ptr);
                let owner_randomized = if same_policy_slot {
                    P::RANDOMIZE_ALLOCATION
                } else {
                    encrypted
                        || !core::ptr::eq(
                            owner_slot,
                            B::get_allocator_ptr_raw_for_encryption::<false>(),
                        )
                };
                // SAFETY: `alloc` is exclusively borrowed for `owner_slot`
                // (`is_allocating` raised), `class` is a valid small size-class
                // index, and `(encrypted, owner_randomized)` matches the owning
                // TLS slot's policy.
                let allocated = unsafe {
                    alloc.alloc_class_for_mode::<P>(class, encrypted, owner_randomized, owner_slot)
                };
                new_ptr = allocated;
                if !new_ptr.is_null() {
                    crate::bin_stats::record_alloc_with_size(class, new_adjusted);
                    let old_class = {
                        // SAFETY: `page` is the live page owning `ptr`;
                        // `size_class` and `block_size` are written once at
                        // page activation. Keep `page` as a raw segment-derived
                        // pointer so `Page::parent_segment_of` retains full
                        // 2 MiB segment provenance.
                        unsafe {
                            old_block_size = Some((*page).block_size);
                            (*page).size_class.index()
                        }
                    };
                    unsafe {
                        // SAFETY: `ptr` (old, valid for `layout.size()`)
                        // and `new_ptr` (fresh, distinct block of at least
                        // `new_adjusted` bytes) are non-overlapping; copy the
                        // preserved prefix once and initialize only the
                        // uncopied tail `[copy_len..new_adjusted]`.
                        let copy_len = core::cmp::min(layout.size(), new_size);
                        core::ptr::copy_nonoverlapping(ptr, new_ptr, copy_len);
                        if new_adjusted > copy_len {
                            initialize_allocated_bytes::<P>(
                                new_ptr.add(copy_len),
                                new_adjusted - copy_len,
                            );
                        }
                        // SAFETY: `segment`/`page_index` identify the live,
                        // initialized, published parent segment and its key
                        // slot, satisfying both `cookie_for_dynamic` and
                        // `free_list_mode_matches`.
                        let cookie = if encrypted {
                            Segment::cookie_for_dynamic(segment, true, page_index)
                        } else {
                            debug_assert!(Segment::free_list_mode_matches(segment, false));
                            0
                        };
                        // SAFETY: `page` is the exclusively-owned live page
                        // pointer with full segment provenance. Keep it raw
                        // (do NOT retag to `&mut Page`), because
                        // `do_local_free_internal_policy` calls
                        // `Page::parent_segment_of` to update
                        // `(*segment).page_linked_mask`.
                        let block = ptr as *mut Block;
                        let page_free = (*page).free;
                        let page_alloc_count = (*page).alloc_count;
                        let randomized = page_randomized || (*page).secondary_free.is_some();
                        if page_alloc_count == 0 {
                            mnemosyne_core::abort::abort_on_corruption(
                                "realloc: page has no live allocations (double free)",
                            );
                        }
                        // SAFETY: `block` is the old user pointer, non-null
                        // by the allocator invariant; `new_unchecked` is
                        // sound and equality with `page_free` is the
                        // double-free guard.
                        if Some(NonNull::new_unchecked(block)) == page_free
                            || (randomized
                                && Some(NonNull::new_unchecked(block)) == (*page).secondary_free)
                        {
                            mnemosyne_core::abort::abort_on_corruption(
                                "realloc: block is the page free-list head (double free)",
                            );
                        }
                        if (*page).list_state != 2
                            && (page_alloc_count != 1 || alloc.is_current_segment(segment))
                        {
                            // SAFETY: in-place free — `block` is the guarded
                            // old block, `cookie` is `page`'s encryption
                            // cookie (`0` when `!encrypted`), and
                            // `page_alloc_count` is its live count (`>= 1`);
                            // dispatch on the owning TLS slot's policy so
                            // cross-policy Windows calls match `alloc_class_for_mode`.
                            if encrypted == P::ENABLE_FREE_LIST_ENCRYPTION
                                && owner_randomized == P::RANDOMIZE_ALLOCATION
                            {
                                crate::free_helpers::commit_in_place_free::<P>(
                                    block,
                                    page,
                                    cookie,
                                    encrypted,
                                    page_alloc_count,
                                    randomized,
                                );
                            } else if encrypted {
                                crate::free_helpers::commit_in_place_free::<
                                    mnemosyne_core::policy::HardenedPolicy,
                                >(
                                    block, page, cookie, true, page_alloc_count, randomized
                                );
                            } else if owner_randomized {
                                crate::free_helpers::commit_in_place_free::<
                                    mnemosyne_core::policy::SecurePolicy,
                                >(
                                    block, page, 0, false, page_alloc_count, randomized
                                );
                            } else {
                                crate::free_helpers::commit_in_place_free::<
                                    mnemosyne_core::policy::StandardPolicy,
                                >(
                                    block, page, 0, false, page_alloc_count, randomized
                                );
                            }
                        } else {
                            // SAFETY: `block` belongs to `page` in `segment`
                            // at `page_index`, and `alloc` owns them —
                            // dispatch on the owning TLS slot's policy. `page`
                            // retains full segment provenance.
                            let _became_empty = if encrypted == P::ENABLE_FREE_LIST_ENCRYPTION
                                && owner_randomized == P::RANDOMIZE_ALLOCATION
                            {
                                crate::free::do_local_free_internal_policy::<P, B>(
                                    alloc, block, page, segment, page_index,
                                )
                            } else if encrypted {
                                crate::free::do_local_free_internal_policy::<
                                    mnemosyne_core::policy::HardenedPolicy,
                                    B,
                                >(
                                    alloc, block, page, segment, page_index
                                )
                            } else if owner_randomized {
                                crate::free::do_local_free_internal_policy::<
                                    mnemosyne_core::policy::SecurePolicy,
                                    B,
                                >(
                                    alloc, block, page, segment, page_index
                                )
                            } else {
                                crate::free::do_local_free_internal_policy::<
                                    mnemosyne_core::policy::StandardPolicy,
                                    B,
                                >(
                                    alloc, block, page, segment, page_index
                                )
                            };
                        }
                    }
                    crate::bin_stats::record_dealloc(old_class);
                    local_free_done = true;
                }
                // SAFETY: `owner_slot` is the owning allocator slot for the
                // segment; clearing the gate on that slot is the matching
                // release of the borrow above.
                unsafe {
                    crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(owner_slot, false)
                };
            }
        }
    }

    if new_ptr.is_null() {
        // SAFETY: `new_size != 0` and `layout.align()` is a valid power-of-two
        // alignment; thread_alloc_layout's contract is met.
        new_ptr = unsafe { thread_alloc_layout::<P, B>(new_size, layout.align()) };
        if new_ptr.is_null() {
            return core::ptr::null_mut();
        }
    }

    if local_free_done {
        if let Some(block_size) = old_block_size
            && mnemosyne_prof::has_free_work(ptr.addr())
        {
            mnemosyne_prof::on_free(ptr, mnemosyne_core::FreedExtent::Block(block_size));
        }
        mnemosyne_prof::on_alloc(new_ptr, mnemosyne_core::RequestedBytes::new(new_size));
    } else {
        // SAFETY: `ptr` and `new_ptr` are distinct live allocations covering at
        // least `layout.size()` and `new_size` bytes respectively; `ptr` is
        // freed once after copying.
        unsafe {
            core::ptr::copy_nonoverlapping(ptr, new_ptr, core::cmp::min(layout.size(), new_size));
            thread_free::<P, B>(ptr);
        }
    }

    new_ptr
}

#[cfg(test)]
mod route_reuse_tests {
    use super::realloc_can_reuse;
    use core::alloc::Layout;

    #[test]
    fn small_shrink_matches_the_historical_half_threshold() {
        let layout = Layout::from_size_align(64, 8).expect("layout");
        assert!(unsafe { realloc_can_reuse(core::ptr::null_mut(), layout, 40) });
        assert!(!unsafe { realloc_can_reuse(core::ptr::null_mut(), layout, 16) });
    }

    #[test]
    fn direct_mapping_is_not_reused_for_a_small_layout() {
        // 24_000 is above the small ceiling; 16_000 is a small class and is
        // still at least half of 24_000. The untyped predicate reused that
        // block. `route` says the layouts disagree, so the block is not reused,
        // and this path returns before it would read `usable_size`.
        let layout = Layout::from_size_align(24_000, 8).expect("layout");
        assert!(!unsafe { realloc_can_reuse(core::ptr::null_mut(), layout, 16_000) });
    }

    #[test]
    fn small_realloc_full_page_wake_preserves_segment_provenance() {
        use crate::local_alloc::TEST_LOCK;
        use crate::{thread_alloc_layout, thread_free_layout, thread_realloc};
        use mnemosyne_backend::MemoryBackendWrapper as Backend;
        use mnemosyne_core::StandardPolicy;

        let _lock = TEST_LOCK.acquire();
        std::thread::spawn(|| {
            let layout_16k = Layout::from_size_align(16_384, 16).expect("layout 16k");
            // Fill a 64 KiB page with 4 x 16 KiB blocks so `list_state == 2`
            // and reallocating one block takes `do_local_free_internal_policy`.
            let mut ptrs = [core::ptr::null_mut::<u8>(); 4];
            for slot in &mut ptrs {
                // SAFETY: valid non-zero layout, freed below.
                *slot = unsafe {
                    thread_alloc_layout::<StandardPolicy, Backend>(
                        layout_16k.size(),
                        layout_16k.align(),
                    )
                };
                assert!(!slot.is_null());
                // SAFETY: valid for 16 KiB.
                unsafe { slot.write_bytes(0xAB, 16) };
            }
            // SAFETY: `ptrs[0]` is live with `layout_16k`.
            let shrunk =
                unsafe { thread_realloc::<StandardPolicy, Backend>(ptrs[0], layout_16k, 32) };
            assert!(!shrunk.is_null());
            // SAFETY: first 16 bytes copied from `ptrs[0]`.
            assert_eq!(unsafe { *shrunk }, 0xAB);
            for slot in ptrs.iter().skip(1) {
                // SAFETY: remaining blocks are still live with `layout_16k`.
                unsafe {
                    thread_free_layout::<StandardPolicy, Backend>(
                        *slot,
                        layout_16k.size(),
                        layout_16k.align(),
                    );
                }
            }
            // Allocate again from the woken page to exercise segment linkage.
            // SAFETY: valid non-zero layout, freed immediately below.
            let again = unsafe {
                thread_alloc_layout::<StandardPolicy, Backend>(
                    layout_16k.size(),
                    layout_16k.align(),
                )
            };
            assert!(!again.is_null());
            // SAFETY: matching frees.
            unsafe {
                thread_free_layout::<StandardPolicy, Backend>(
                    again,
                    layout_16k.size(),
                    layout_16k.align(),
                );
                thread_free_layout::<StandardPolicy, Backend>(shrunk, 32, layout_16k.align());
            }
        })
        .join()
        .expect("full-page realloc worker panicked");
    }
}
