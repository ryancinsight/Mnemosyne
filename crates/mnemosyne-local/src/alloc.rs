use crate::per_cpu;
use crate::validation::{allocate_large_or_huge_initialized, initialize_allocated_bytes};
use crate::{LocalAllocatorSelector, ThreadAllocator};
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::policy::AllocPolicy;
use mnemosyne_core::validation::{is_valid_alloc_request, is_valid_layout_alloc_request};

/// Allocates a memory block of the given size and alignment.
///
/// # Safety
///
/// This function is unsafe because it handles raw pointers and manual layouts.
///
/// The TLS allocator is keyed by `(B, P::ENABLE_FREE_LIST_ENCRYPTION)`, so
/// pages owned by standard and encrypted policies cannot share an active-page
/// list. Free and realloc operations still derive link encoding from the
/// owning segment because their caller policy may differ from the policy that
/// created the allocation.
/// Returns a null pointer rather than panicking when `size` is zero or `align`
/// is not a power of two, so callers check the result.
///
/// # Examples
///
/// ```
/// use mnemosyne_local::{thread_alloc, thread_free};
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
///
/// // SAFETY: 64 is nonzero, 16 is a power of two, and the block is freed
/// // exactly once below under the same policy and backend it was taken from.
/// unsafe {
///     let p = thread_alloc::<StandardPolicy, Backend>(64, 16);
///     assert!(!p.is_null());
///     assert_eq!(p as usize % 16, 0, "the returned block honours `align`");
///
///     p.write_bytes(0xA5, 64);
///     assert_eq!(*p, 0xA5);
///     assert_eq!(*p.add(63), 0xA5);
///
///     thread_free::<StandardPolicy, Backend>(p);
/// }
///
/// // An invalid request is reported, not raised.
/// // SAFETY: no allocation is produced, so nothing needs freeing.
/// unsafe {
///     assert!(thread_alloc::<StandardPolicy, Backend>(0, 16).is_null());
///     assert!(thread_alloc::<StandardPolicy, Backend>(64, 3).is_null());
/// }
/// ```
#[inline(always)]
pub unsafe fn thread_alloc<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>(
    size: usize,
    align: usize,
) -> *mut u8 {
    if !is_valid_alloc_request(size, align) {
        return core::ptr::null_mut();
    }
    // Per-policy allocation size limit (zero means no limit beyond the global ceiling).
    if P::MAX_ALLOC_SIZE_LIMIT != 0 && size > P::MAX_ALLOC_SIZE_LIMIT {
        return core::ptr::null_mut();
    }

    let ptr = {
        // SAFETY: `is_valid_alloc_request` validated `size` and `align` above,
        // satisfying `thread_alloc_checked`'s preconditions.
        unsafe { thread_alloc_checked::<P, B, false>(size, align) }
    };
    if !ptr.is_null() {
        mnemosyne_prof::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(size));
    }
    ptr
}

/// Allocates from a Rust `Layout`-validated request.
/// nonzero power-of-two alignment contract while still enforcing Mnemosyne's
/// allocator-specific bounds.
///
/// # Safety
///
/// `size` must be nonzero and `align` must come from a valid `Layout`.
/// # Examples
///
/// ```
/// use core::alloc::Layout;
/// use mnemosyne_local::{thread_alloc_layout, thread_free_layout};
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
///
/// let layout = Layout::new::<[u64; 8]>();
///
/// // SAFETY: `size`/`align` come from a `Layout`, so the alignment contract
/// // holds, and the same layout is handed back to the matching free below.
/// unsafe {
///     let p = thread_alloc_layout::<StandardPolicy, Backend>(layout.size(), layout.align());
///     assert!(!p.is_null());
///     assert_eq!(p as usize % layout.align(), 0);
///
///     p.cast::<[u64; 8]>().write([7; 8]);
///     assert_eq!(p.cast::<[u64; 8]>().read(), [7; 8]);
///
///     thread_free_layout::<StandardPolicy, Backend>(p, layout.size(), layout.align());
/// }
/// ```
#[inline(always)]
pub unsafe fn thread_alloc_layout<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>(
    size: usize,
    align: usize,
) -> *mut u8 {
    if !is_valid_layout_alloc_request(size, align) {
        return core::ptr::null_mut();
    }
    // Per-policy allocation size limit (zero means no limit beyond the global ceiling).
    if P::MAX_ALLOC_SIZE_LIMIT != 0 && size > P::MAX_ALLOC_SIZE_LIMIT {
        return core::ptr::null_mut();
    }

    debug_assert!(
        align != 0 && align.is_power_of_two(),
        "Layout-validated allocation received invalid alignment {align}"
    );
    // SAFETY: `size` comes from a valid `Layout` (non-zero, checked above);
    // `align` is a non-zero power of two per the Layout contract.
    let ptr = unsafe { thread_alloc_checked::<P, B, false>(size, align) };
    if !ptr.is_null() {
        mnemosyne_prof::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(size));
    }
    ptr
}

/// Zero-initialized counterpart to [`thread_alloc_layout`].
///
/// Skips redundant zeroing on fresh OS mappings when
/// `B::FRESH_MAPPINGS_ZEROED` is `true`, while always zeroing small blocks and
/// recycled huge-pool segments.
///
/// # Safety
///
/// Same contract as [`thread_alloc_layout`].
#[inline(always)]
pub unsafe fn thread_alloc_layout_zeroed<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>(
    size: usize,
    align: usize,
) -> *mut u8 {
    if !is_valid_layout_alloc_request(size, align) {
        return core::ptr::null_mut();
    }
    if P::MAX_ALLOC_SIZE_LIMIT != 0 && size > P::MAX_ALLOC_SIZE_LIMIT {
        return core::ptr::null_mut();
    }
    debug_assert!(
        align != 0 && align.is_power_of_two(),
        "Layout-validated allocation received invalid alignment {align}"
    );
    // SAFETY: `size` comes from a valid `Layout` (non-zero, checked above);
    // `align` is a non-zero power of two per the Layout contract.
    let ptr = unsafe { thread_alloc_checked::<P, B, true>(size, align) };
    if !ptr.is_null() {
        mnemosyne_prof::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(size));
    }
    ptr
}

/// Allocates a block whose size and alignment are compile-time constants.
///
/// Validation against [`is_valid_alloc_request`], `P::MAX_ALLOC_SIZE_LIMIT`, and
/// small-class routing all fold away during monomorphization without requiring
/// unstable `generic_const_exprs`. Returns a null pointer when `SIZE` or `ALIGN`
/// violates Mnemosyne's request bounds (for example `SIZE == 0` or a
/// non-power-of-two `ALIGN`).
///
/// # Safety
///
/// Same ownership, policy, backend, and deallocation contract as
/// [`thread_alloc`]. Any non-null returned pointer must be freed exactly once
/// under the matching backend and policy (or layout).
#[inline(always)]
pub unsafe fn thread_alloc_sized<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const SIZE: usize,
    const ALIGN: usize,
>() -> *mut u8 {
    // SAFETY: forwarded — `SIZE` and `ALIGN` are validated inside
    // `thread_alloc_const_validated`, which shares this safety contract.
    unsafe { thread_alloc_const_validated::<P, B, false>(SIZE, ALIGN) }
}

/// Zero-initialized counterpart to [`thread_alloc_sized`].
///
/// # Safety
///
/// Same contract as [`thread_alloc_sized`].
#[inline(always)]
pub unsafe fn thread_alloc_zeroed_sized<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const SIZE: usize,
    const ALIGN: usize,
>() -> *mut u8 {
    // SAFETY: forwarded — `SIZE` and `ALIGN` are validated inside
    // `thread_alloc_const_validated`.
    unsafe { thread_alloc_const_validated::<P, B, true>(SIZE, ALIGN) }
}

/// Allocates uninitialized storage for one value of type `T`, using
/// `size_of::<T>()` and `align_of::<T>()` as monomorphization-time constants.
///
/// Returns a null pointer when `T` is a zero-sized type or its layout exceeds
/// Mnemosyne's request bounds.
///
/// # Safety
///
/// Same ownership, policy, backend, and deallocation contract as
/// [`thread_alloc`]. The returned storage is uninitialized (unless `P`
/// zero-initializes) and must be freed exactly once under the matching backend
/// and policy (or `Layout::new::<T>()`).
#[inline(always)]
pub unsafe fn thread_alloc_typed<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    T,
>() -> *mut T {
    // SAFETY: `size_of::<T>()` and `align_of::<T>()` are validated inside
    // `thread_alloc_const_validated`; any non-null return is aligned to
    // `align_of::<T>()` and valid for `size_of::<T>()` bytes.
    unsafe {
        thread_alloc_const_validated::<P, B, false>(
            core::mem::size_of::<T>(),
            core::mem::align_of::<T>(),
        )
        .cast::<T>()
    }
}

/// Zero-initialized counterpart to [`thread_alloc_typed`].
///
/// # Safety
///
/// Same contract as [`thread_alloc_typed`]; returned bytes are zeroed.
#[inline(always)]
pub unsafe fn thread_alloc_zeroed_typed<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    T,
>() -> *mut T {
    // SAFETY: `size_of::<T>()` and `align_of::<T>()` are validated inside
    // `thread_alloc_const_validated`.
    unsafe {
        thread_alloc_const_validated::<P, B, true>(
            core::mem::size_of::<T>(),
            core::mem::align_of::<T>(),
        )
        .cast::<T>()
    }
}

/// Allocates a memory block using typed [`mnemosyne_core::RequestedBytes`] and
/// [`mnemosyne_core::Align`] arguments so size and alignment cannot be
/// transposed at compile time.
///
/// # Safety
///
/// Same contract as [`thread_alloc`]: returns a null pointer when `size` or
/// `align` violates the allocator's request bounds, and any non-null block must
/// be freed exactly once under the matching backend and policy.
///
/// # Examples
///
/// Transposing `align` and `size` fails to compile:
///
/// ```compile_fail,E0308
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
/// use mnemosyne_core::{Align, RequestedBytes, StandardPolicy};
/// use mnemosyne_local::thread_alloc_request;
///
/// let size = RequestedBytes::new(64);
/// let align = Align::CACHE_LINE;
/// // SAFETY: rejected at compile time due to swapped arguments.
/// let _ = unsafe { thread_alloc_request::<StandardPolicy, Backend>(align, size) };
/// ```
#[inline(always)]
pub unsafe fn thread_alloc_request<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>(
    size: mnemosyne_core::RequestedBytes,
    align: mnemosyne_core::Align,
) -> *mut u8 {
    // SAFETY: forwarded — `thread_alloc` validates `size` and `align` and
    // carries the identical safety contract.
    unsafe { thread_alloc::<P, B>(size.get(), align.as_usize()) }
}

#[inline(always)]
const fn const_max(a: usize, b: usize) -> usize {
    if a > b { a } else { b }
}

#[inline(always)]
pub(crate) const fn const_route_small_class(size: usize, align: usize) -> Option<usize> {
    let Some(typed_align) = mnemosyne_core::Align::new(align) else {
        return None;
    };
    match mnemosyne_core::route_parts(mnemosyne_core::RequestedBytes::new(size), typed_align) {
        mnemosyne_core::Route::Small(class) => Some(class.index()),
        mnemosyne_core::Route::Large | mnemosyne_core::Route::Huge => None,
    }
}

#[inline(always)]
unsafe fn thread_alloc_const_validated<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const ZEROED: bool,
>(
    size: usize,
    align: usize,
) -> *mut u8 {
    if !is_valid_alloc_request(size, align) {
        return core::ptr::null_mut();
    }
    if P::MAX_ALLOC_SIZE_LIMIT != 0 && size > P::MAX_ALLOC_SIZE_LIMIT {
        return core::ptr::null_mut();
    }
    let adjusted_size = const_max(size, align);
    let ptr = match const_route_small_class(size, align) {
        Some(class) => {
            // SAFETY: `size` and `align` were validated by
            // `is_valid_alloc_request` above, and `class` came from
            // `route_parts`.
            unsafe { thread_alloc_small_class::<P, B, ZEROED>(class, size, adjusted_size, align) }
        }
        None => {
            if let Some(span_pages) = mnemosyne_core::medium_run_pages(size, align) {
                // SAFETY: `size`/`align` validated above and fit a medium slab run.
                unsafe { alloc_medium_slab::<P, B, ZEROED>(span_pages, adjusted_size, align) }
            } else {
                // SAFETY: `adjusted_size` is non-zero and `align` is a power of two,
                // validated by `is_valid_alloc_request` above.
                unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) }
            }
        }
    };
    if !ptr.is_null() {
        mnemosyne_prof::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(size));
    }
    ptr
}

/// Returns a small size class for a validated request, or `None` for large/huge allocation.
///
/// Callers must first validate the size and alignment against the allocator's
/// request bounds. Alignment must be a nonzero power of two.
///
/// The small path can serve an allocation requiring `align` bytes whenever the
/// chosen class's block stride is a multiple of `align`: pages start
/// `ALLOC_PAGE_BYTES`-aligned and blocks are carved at `block_size` stride, so
/// `block_size % align == 0` makes every block `align`-aligned (`align` is a
/// validated power of two). Rounding the request up to a multiple of `align`
/// first lets the lookup land on such a class for most sizes; non-power-of-two
/// stride classes (48/80/96/…) return `None` and route to the huge path. This
/// keeps small high-alignment allocations — e.g. 64-byte-aligned SIMD buffers —
/// out of the ~2 MiB-per-allocation huge path, which previously caught every
/// `align > 16` request regardless of size.
///
/// `alloc` routes on this; `free` derives its `LAYOUT_PROVES_SMALL` fast path
/// from the same decision, so the two can never disagree on whether a block is
/// small (a disagreement would be undefined behavior).
#[inline(always)]
pub fn small_path_class(size: usize, align: usize) -> Option<usize> {
    // One classifier. `route` / `small_class_index` in `mnemosyne-core` is the
    // decision alloc, realloc, and free all consume.
    mnemosyne_core::small_class_index(size, align)
}

#[inline(always)]
unsafe fn thread_alloc_checked<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const ZEROED: bool,
>(
    size: usize,
    align: usize,
) -> *mut u8 {
    let adjusted_size = core::cmp::max(size, align);

    let class = match small_path_class(size, align) {
        Some(c) => c,
        None => {
            if let Some(span_pages) = mnemosyne_core::medium_run_pages(size, align) {
                // SAFETY: `size`/`align` validated upstream and fit a medium slab run.
                return unsafe {
                    alloc_medium_slab::<P, B, ZEROED>(span_pages, adjusted_size, align)
                };
            }
            // SAFETY: `adjusted_size` is non-zero and `align` is a power of two
            // — validated by `is_valid_alloc_request` upstream.
            return unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) };
        }
    };

    // SAFETY: `size` and `align` were validated upstream, and `class` came from
    // `small_path_class(size, align)`.
    unsafe { thread_alloc_small_class::<P, B, ZEROED>(class, size, adjusted_size, align) }
}

#[cold]
#[inline(never)]
unsafe fn alloc_medium_slab<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const ZEROED: bool,
>(
    span_pages: usize,
    adjusted_size: usize,
    align: usize,
) -> *mut u8 {
    let slot_ptr = B::get_allocator_ptr_for_policy::<P>();
    if slot_ptr.is_null()
        // SAFETY: `slot_ptr` is non-null and points to this thread's initialized TLS slot.
        || unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::is_allocating(slot_ptr) }
    {
        // SAFETY: `adjusted_size != 0` and `align` is a power of two.
        return unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) };
    }
    // SAFETY: thread-affine live TLS slot with re-entrancy gate clear.
    unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(slot_ptr, true) };
    // SAFETY: `slot_ptr` is non-null, properly aligned, and exclusive while `is_allocating` is true.
    let alloc = unsafe { &mut *(slot_ptr as *mut ThreadAllocator<B>) };
    // SAFETY: `alloc` is exclusively borrowed and `slot_ptr` carries full slot provenance.
    let ptr = unsafe { alloc.alloc_medium_run::<P, ZEROED>(span_pages, slot_ptr) };
    // SAFETY: releases the re-entrancy gate set above on the same thread-affine slot.
    unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(slot_ptr, false) };
    if ptr.is_null() {
        // SAFETY: fallback on medium slab OOM/recommit refusal.
        return unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) };
    }
    ptr
}

/// Shared small-class fast path for `thread_alloc_checked` and
/// `thread_alloc_const_validated`.
///
/// # Safety
///
/// `size` and `align` must satisfy `is_valid_alloc_request`, `adjusted_size`
/// must equal `max(size, align)`, and `class` must be the valid size-class
/// index produced by `route_parts` / `small_path_class` for `(size, align)`.
#[inline(always)]
unsafe fn thread_alloc_small_class<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const ZEROED: bool,
>(
    class: usize,
    size: usize,
    adjusted_size: usize,
    align: usize,
) -> *mut u8 {
    let slot_ptr = B::get_allocator_ptr_raw_for_policy::<P>();
    if !slot_ptr.is_null() {
        // SAFETY: `get_allocator_ptr_raw` returns this thread's TLS slot
        // address (identical in value to the allocator address, by the slot's
        // offset-0 invariant); the non-null check confirms it is initialized.
        // Gate before borrowing: reading it through a `&mut` formed here would
        // be the aliasing the gate exists to reject.
        if !unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::is_allocating(slot_ptr) } {
            // SAFETY: the gate proves no outer borrow of this thread's
            // allocator is live, and the slot is thread-affine, so this `&mut`
            // is the sole live reference.
            let alloc = unsafe { &mut *(slot_ptr as *mut ThreadAllocator<B>) };
            // SAFETY: `class` is a valid size-class index from `small_path_class`
            // (bounded by `NUM_SIZE_CLASSES`), so indexing the fixed-size
            // `active_pages` array unchecked is in bounds.
            if let Some(page_ptr) = unsafe { *alloc.active_pages.get_unchecked(class) } {
                // SAFETY: `page_ptr` is a live `NonNull<Page>` taken from this
                // thread's active-page list; `alloc` holds exclusive access, so
                // no aliasing `&mut` to the page exists.
                let page = page_ptr.as_ptr();
                // SAFETY: `page` is a valid, exclusively-borrowed page of `class`;
                // the page-local fast path only touches that page's free list.
                if let Some((block, zero_state)) = unsafe {
                    crate::local_alloc::page::try_allocate_page_local_with_zero_state::<P>(page)
                } {
                    // SAFETY: `block` is a freshly carved block owned by caller.
                    return unsafe {
                        finalize_small_alloc::<P, ZEROED>(
                            block.as_ptr() as *mut u8,
                            class,
                            size,
                            adjusted_size,
                            zero_state,
                        )
                    };
                }
                // SAFETY: same valid `page`; reclaim path adopts cross-thread
                // frees back into this page's local free list before allocating.
                if let Some(block) = unsafe {
                    crate::local_alloc::page::try_reclaim_and_allocate::<P>(
                        page,
                        &mut alloc.cross_thread_reclaimed,
                    )
                } {
                    // SAFETY: reclaimed block is now owned by this allocation path.
                    return unsafe {
                        finalize_small_alloc::<P, ZEROED>(
                            block.as_ptr() as *mut u8,
                            class,
                            size,
                            adjusted_size,
                            crate::local_alloc::page::BlockZeroState::Dirty,
                        )
                    };
                }
            }
        }
        // SAFETY: `slot_ptr` is the live, non-null TLS slot/allocator address,
        // so `new_unchecked` produces a valid `NonNull` the cold path reuses
        // without re-reading the TLS slot. Handed over as `*mut c_void` (never
        // narrowed through a reference): the cold path checks the gate first.
        unsafe {
            thread_alloc_cold::<P, B, ZEROED>(
                class,
                size,
                adjusted_size,
                align,
                Some(core::ptr::NonNull::new_unchecked(slot_ptr)),
            )
        }
    } else {
        // SAFETY: `class`, `adjusted_size`, and `align` are all validated;
        // no TLS allocator slot is available so the cold path is used.
        unsafe { thread_alloc_cold::<P, B, ZEROED>(class, size, adjusted_size, align, None) }
    }
}

#[cold]
#[inline(never)]
unsafe fn thread_alloc_cold<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const ZEROED: bool,
>(
    class: usize,
    requested_size: usize,
    adjusted_size: usize,
    align: usize,
    alloc_opt: Option<core::ptr::NonNull<core::ffi::c_void>>,
) -> *mut u8 {
    if B::ENABLE_CPU_CACHE {
        let cpu_ptr = per_cpu::try_alloc_cpu_in::<P>(B::cpu_cache(), class);
        if !cpu_ptr.is_null() {
            // SAFETY: `cpu_ptr` is a freshly reserved block for `class`; the
            // initialization and accounting happen exactly once here.
            return unsafe {
                finalize_small_alloc::<P, ZEROED>(
                    cpu_ptr,
                    class,
                    requested_size,
                    adjusted_size,
                    crate::local_alloc::page::BlockZeroState::Dirty,
                )
            };
        }
    }

    let slot_ptr = match alloc_opt {
        Some(p) => p.as_ptr(),
        None => B::get_allocator_ptr_for_policy::<P>(),
    };
    if slot_ptr.is_null() {
        // SAFETY: `adjusted_size != 0` and `align` is a power of two.
        return unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) };
    }
    // SAFETY: this thread's live TLS slot address (== the allocator address).

    // Gate before borrowing.
    if unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::is_allocating(slot_ptr) } {
        // SAFETY: `adjusted_size != 0` and `align` is a power of two.
        return unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) };
    }

    unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(slot_ptr, true) };
    // SAFETY: the gate proves no other borrow of this thread's allocator is
    // live, and the slot is thread-affine.
    let alloc = unsafe { &mut *(slot_ptr as *mut ThreadAllocator<B>) };
    let (ptr, zero_state) = unsafe {
        alloc.alloc_cold_skip_head_reclaim_with_zero_state::<P>(
            class,
            alloc_opt.is_some(),
            slot_ptr,
        )
    };
    unsafe { crate::tls_slot::LocalAllocatorSlot::<B>::set_allocating(slot_ptr, false) };

    // SAFETY: either finalizes a freshly allocated `class` block or routes
    // the validated request through the large/huge fallback.
    unsafe {
        finalize_small_alloc_or_fallback::<P, B, ZEROED>(
            ptr,
            class,
            requested_size,
            adjusted_size,
            align,
            zero_state,
        )
    }
}

#[inline(always)]
unsafe fn finalize_small_alloc<P: AllocPolicy, const ZEROED: bool>(
    ptr: *mut u8,
    class: usize,
    requested_size: usize,
    adjusted_size: usize,
    zero_state: crate::local_alloc::page::BlockZeroState,
) -> *mut u8 {
    use crate::local_alloc::page::BlockZeroState;
    use mnemosyne_core::types::Block;
    // SAFETY: `ptr` is a freshly allocated block owned by the caller.
    unsafe {
        if ZEROED && !P::ZERO_INITIALIZE {
            match zero_state {
                BlockZeroState::CleanAll => {}
                BlockZeroState::CleanExceptFreeHeader => {
                    core::ptr::write_bytes(
                        ptr,
                        0,
                        requested_size.min(Block::FREE_LIST_HEADER_BYTES),
                    );
                }
                BlockZeroState::Dirty => {
                    core::ptr::write_bytes(ptr, 0, requested_size);
                }
            }
        } else if P::ZERO_INITIALIZE {
            match zero_state {
                BlockZeroState::CleanAll => {}
                BlockZeroState::CleanExceptFreeHeader => {
                    core::ptr::write_bytes(
                        ptr,
                        0,
                        adjusted_size.min(Block::FREE_LIST_HEADER_BYTES),
                    );
                }
                BlockZeroState::Dirty => {
                    core::ptr::write_bytes(ptr, 0, adjusted_size);
                }
            }
        } else {
            initialize_allocated_bytes::<P>(ptr, adjusted_size);
        }
    }
    crate::bin_stats::record_alloc_with_size(class, adjusted_size);
    ptr
}

#[inline(always)]
unsafe fn finalize_small_alloc_or_fallback<
    P: AllocPolicy,
    B: HasSegmentPool,
    const ZEROED: bool,
>(
    ptr: *mut u8,
    class: usize,
    requested_size: usize,
    adjusted_size: usize,
    align: usize,
    zero_state: crate::local_alloc::page::BlockZeroState,
) -> *mut u8 {
    if ptr.is_null() {
        // SAFETY: caller guarantees `adjusted_size != 0` and a valid
        // power-of-two alignment.
        unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) }
    } else {
        // SAFETY: `ptr` is a freshly allocated small block for `class`.
        unsafe {
            finalize_small_alloc::<P, ZEROED>(ptr, class, requested_size, adjusted_size, zero_state)
        }
    }
}

#[inline(always)]
unsafe fn fallback_large_or_huge<P: AllocPolicy, B: HasSegmentPool, const ZEROED: bool>(
    adjusted_size: usize,
    align: usize,
) -> *mut u8 {
    // SAFETY: caller guarantees `adjusted_size != 0` and valid power-of-two
    // alignment.
    unsafe {
        allocate_large_or_huge_initialized::<B>(
            adjusted_size,
            align,
            P::ENABLE_POISONING,
            P::ZERO_INITIALIZE || ZEROED,
            P::POISON_ALLOC_BYTE,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{thread_alloc_request, thread_alloc_sized, thread_alloc_typed};
    use crate::thread_free;
    use mnemosyne_backend::MemoryBackendWrapper as Backend;
    use mnemosyne_core::constants::{MAX_ALLOC_SIZE, SEGMENT_SIZE};
    use mnemosyne_core::{Align, RequestedBytes, StandardPolicy};

    #[repr(align(64))]
    struct CacheLine([u8; 64]);

    const OVER_MAX_ALLOC: usize = MAX_ALLOC_SIZE + 1;
    const OVER_SEGMENT_ALIGN: usize = SEGMENT_SIZE * 2;

    #[test]
    fn thread_alloc_sized_handles_small_over_aligned_large_and_invalid() {
        let _guard = crate::local_alloc::TEST_LOCK.acquire();

        // SAFETY: valid requests; each non-null pointer is freed once below.
        unsafe {
            let small = thread_alloc_sized::<StandardPolicy, Backend, 64, 16>();
            assert!(!small.is_null());
            assert_eq!(small.addr() % 16, 0);
            small.write_bytes(0x5A, 64);
            assert_eq!(*small.add(63), 0x5A);
            thread_free::<StandardPolicy, Backend>(small);

            let over_aligned = thread_alloc_sized::<StandardPolicy, Backend, 32, 64>();
            assert!(!over_aligned.is_null());
            assert_eq!(over_aligned.addr() % 64, 0);
            over_aligned.write_bytes(0xA5, 32);
            assert_eq!(*over_aligned.add(31), 0xA5);
            thread_free::<StandardPolicy, Backend>(over_aligned);

            let large = thread_alloc_sized::<StandardPolicy, Backend, 20_000, 64>();
            assert!(!large.is_null());
            assert_eq!(large.addr() % 64, 0);
            large.write_bytes(0x3C, 20_000);
            assert_eq!(*large.add(19_999), 0x3C);
            thread_free::<StandardPolicy, Backend>(large);

            assert!(thread_alloc_sized::<StandardPolicy, Backend, 0, 16>().is_null());
            assert!(thread_alloc_sized::<StandardPolicy, Backend, 64, 0>().is_null());
            assert!(thread_alloc_sized::<StandardPolicy, Backend, 64, 3>().is_null());
            assert!(thread_alloc_sized::<StandardPolicy, Backend, OVER_MAX_ALLOC, 16>().is_null());
            assert!(
                thread_alloc_sized::<StandardPolicy, Backend, 64, OVER_SEGMENT_ALIGN>().is_null()
            );
        }
    }

    #[test]
    fn thread_alloc_typed_handles_scalars_over_aligned_and_zst() {
        let _guard = crate::local_alloc::TEST_LOCK.acquire();

        // SAFETY: each non-null pointer is aligned and sized for its type,
        // initialized before reading, and freed once under the same policy.
        unsafe {
            let num = thread_alloc_typed::<StandardPolicy, Backend, u64>();
            assert!(!num.is_null());
            assert_eq!(num.addr() % core::mem::align_of::<u64>(), 0);
            num.write(0xDEAD_BEEF_CAFE_BABE);
            assert_eq!(num.read(), 0xDEAD_BEEF_CAFE_BABE);
            thread_free::<StandardPolicy, Backend>(num.cast());

            let line = thread_alloc_typed::<StandardPolicy, Backend, CacheLine>();
            assert!(!line.is_null());
            assert_eq!(line.addr() % 64, 0);
            line.write(CacheLine([7; 64]));
            assert_eq!(line.read().0[63], 7);
            thread_free::<StandardPolicy, Backend>(line.cast());

            assert!(thread_alloc_typed::<StandardPolicy, Backend, ()>().is_null());

            let sec = thread_alloc_typed::<mnemosyne_core::SecurePolicy, Backend, u64>();
            assert!(!sec.is_null());
            assert_eq!(
                sec.read(),
                0,
                "SecurePolicy must zero-initialize typed alloc"
            );
            sec.write(42);
            assert_eq!(sec.read(), 42);
            thread_free::<mnemosyne_core::SecurePolicy, Backend>(sec.cast());

            let hard = thread_alloc_typed::<mnemosyne_core::HardenedPolicy, Backend, u64>();
            assert!(!hard.is_null());
            assert_eq!(
                hard.read(),
                0,
                "HardenedPolicy must zero-initialize typed alloc"
            );
            hard.write(99);
            assert_eq!(hard.read(), 99);
            thread_free::<mnemosyne_core::HardenedPolicy, Backend>(hard.cast());
        }
    }

    #[test]
    fn thread_alloc_request_honors_typed_size_and_align() {
        let _guard = crate::local_alloc::TEST_LOCK.acquire();

        // SAFETY: valid typed request; freed once under the same policy/backend.
        unsafe {
            let ptr = thread_alloc_request::<StandardPolicy, Backend>(
                RequestedBytes::new(128),
                Align::CACHE_LINE,
            );
            assert!(!ptr.is_null());
            assert_eq!(ptr.addr() % Align::CACHE_LINE.as_usize(), 0);
            ptr.write_bytes(0x7E, 128);
            assert_eq!(*ptr.add(127), 0x7E);
            thread_free::<StandardPolicy, Backend>(ptr);
        }
    }
}
