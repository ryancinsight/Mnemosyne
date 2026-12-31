use crate::per_cpu;
use crate::validation::init_bytes;
use crate::validation::initialize_allocated_bytes;
use crate::{LocalAllocatorSelector, ThreadAllocator};
use mnemosyne_arena::{HasSegmentPool, allocate_large_or_huge_with_freshness};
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
            // SAFETY: `adjusted_size` is non-zero and `align` is a power of two
            // — validated by `is_valid_alloc_request` upstream.
            return unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) };
        }
    };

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
                if let Some(block) =
                    unsafe { crate::local_alloc::page::try_allocate_page_local::<P>(page) }
                {
                    // SAFETY: `block` is a freshly carved block owned by caller.
                    return unsafe {
                        finalize_small_alloc::<P, ZEROED>(
                            block.as_ptr() as *mut u8,
                            class,
                            size,
                            adjusted_size,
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
                        )
                    };
                }
            }
        }
        // SAFETY: `slot_ptr` is the live, non-null TLS slot/allocator address,
        // so `new_unchecked` produces a valid `NonNull` the cold path reuses
        // without re-reading the TLS slot. Handed over as a pointer, not a
        // borrow: the cold path re-checks the gate before forming one.
        unsafe {
            thread_alloc_cold::<P, B, ZEROED>(
                class,
                size,
                adjusted_size,
                align,
                Some(core::ptr::NonNull::new_unchecked(
                    slot_ptr as *mut ThreadAllocator<B>,
                )),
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
    alloc_opt: Option<core::ptr::NonNull<ThreadAllocator<B>>>,
) -> *mut u8 {
    if B::ENABLE_CPU_CACHE {
        let cpu_ptr = per_cpu::try_alloc_cpu::<P>(class);
        if !cpu_ptr.is_null() {
            // SAFETY: `cpu_ptr` is a freshly reserved block for `class`; the
            // initialization and accounting happen exactly once here.
            return unsafe {
                finalize_small_alloc::<P, ZEROED>(cpu_ptr, class, requested_size, adjusted_size)
            };
        }
    }

    let slot_ptr = match alloc_opt {
        Some(p) => p.as_ptr().cast::<core::ffi::c_void>(),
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
    let ptr = unsafe { alloc.alloc_cold_skip_head_reclaim::<P>(class, alloc_opt.is_some()) };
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
        )
    }
}

#[inline(always)]
unsafe fn finalize_small_alloc<P: AllocPolicy, const ZEROED: bool>(
    ptr: *mut u8,
    class: usize,
    requested_size: usize,
    adjusted_size: usize,
) -> *mut u8 {
    // SAFETY: `ptr` is a freshly allocated block owned by the caller.
    unsafe {
        if ZEROED && !P::ZERO_INITIALIZE {
            core::ptr::write_bytes(ptr, 0, requested_size);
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
) -> *mut u8 {
    if ptr.is_null() {
        // SAFETY: caller guarantees `adjusted_size != 0` and a valid
        // power-of-two alignment.
        unsafe { fallback_large_or_huge::<P, B, ZEROED>(adjusted_size, align) }
    } else {
        // SAFETY: `ptr` is a freshly allocated small block for `class`.
        unsafe { finalize_small_alloc::<P, ZEROED>(ptr, class, requested_size, adjusted_size) }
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

/// Allocates a large/huge block and initializes it per policy. Extracted so
/// the non-P body compiles once per `B`; callers pass the policy flags as
/// plain booleans which the compiler constant-folds.
///
/// # Safety
///
/// `size != 0` and `align` is a non-zero power of two.
#[inline(always)]
unsafe fn allocate_large_or_huge_initialized<B: HasSegmentPool>(
    size: usize,
    align: usize,
    enable_poisoning: bool,
    zero_init: bool,
    poison_alloc_byte: u8,
) -> *mut u8 {
    let (ptr, is_fresh_os_mapping) = {
        // SAFETY: `size != 0` and `align` is valid per the caller's contract.
        unsafe { allocate_large_or_huge_with_freshness::<B>(size, align, enable_poisoning) }
    };
    if !ptr.is_null() {
        let needs_zero = zero_init && !(is_fresh_os_mapping && B::FRESH_MAPPINGS_ZEROED);
        // SAFETY: `ptr` is a freshly allocated block; `size` bytes of
        // writes stay within the allocation.
        unsafe { init_bytes(ptr, size, needs_zero, enable_poisoning, poison_alloc_byte) };
    }
    ptr
}
