//! The public free entry points.

use super::classified::thread_free_classified;
use crate::LocalAllocatorSelector;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::policy::AllocPolicy;
/// Frees a memory block.
///
/// # Safety
///
/// The ptr must be valid and must have been returned by a previous allocation.
/// A null pointer is ignored, matching `free(NULL)`.
///
/// `ptr` must carry provenance over the whole block the allocating call
/// returned (at least [`usable_size(ptr)`](crate::usable_size) bytes), as the
/// returned pointer does: the free path writes the free-list link, the
/// hardened canary and the poison fill into the block through `ptr`. A pointer
/// narrowed to fewer bytes, for example through a reference or a `Box` of a
/// smaller request, does not qualify (ADR 0012).
///
/// # Examples
///
/// ```
/// use mnemosyne_local::{thread_alloc, thread_free};
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
///
/// // SAFETY: `p` comes from `thread_alloc` and is freed exactly once. Freeing
/// // it twice, or freeing a pointer this allocator did not return, is
/// // undefined behaviour that the allocator aborts on when it detects it.
/// unsafe {
///     let p = thread_alloc::<StandardPolicy, Backend>(32, 8);
///     assert!(!p.is_null());
///     thread_free::<StandardPolicy, Backend>(p);
///
///     // Freeing null is a no-op, so callers need no guard of their own.
///     thread_free::<StandardPolicy, Backend>(core::ptr::null_mut());
/// }
/// ```
#[inline(always)]
pub unsafe fn thread_free<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>(
    ptr: *mut u8,
) {
    // SAFETY: forwarded under `thread_free`'s own contract — `ptr` came from this
    // allocator and is freed once; `false` keeps the unclassified path.
    unsafe { thread_free_classified::<P, B, false>(ptr) }
}

/// Frees a memory block when the caller has a valid Rust `Layout`.
///
/// The layout-proven small path monomorphizes out the large/huge classifier
/// branch while retaining the raw `thread_free` fallback for large, huge, or
/// unusual-alignment allocations.
///
/// # Safety
///
/// Same contract as [`thread_free`], including its provenance requirement
/// over the whole block, and `size`/`align` must come from the original
/// allocation layout.
/// # Examples
///
/// ```
/// use core::alloc::Layout;
/// use mnemosyne_local::{thread_alloc_layout, thread_free_layout};
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
///
/// let layout = Layout::from_size_align(96, 16).expect("96/16 is a valid layout");
///
/// // SAFETY: the `size`/`align` passed to the free are the ones the
/// // allocation was made with; a mismatched layout would misroute the free.
/// unsafe {
///     let p = thread_alloc_layout::<StandardPolicy, Backend>(layout.size(), layout.align());
///     assert!(!p.is_null());
///     thread_free_layout::<StandardPolicy, Backend>(p, layout.size(), layout.align());
/// }
/// ```
#[inline(always)]
pub unsafe fn thread_free_layout<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>(
    ptr: *mut u8,
    size: usize,
    align: usize,
) {
    // Derive the layout-proven small fast path from the same routing decision
    // `alloc` used, so the two never disagree on whether a block is small
    // (a disagreement would treat a huge allocation as small — UB). This now
    // also covers `align > MIN_BLOCK_SIZE` small allocations served by the
    // alignment-aware small path.
    // SAFETY: `thread_free_layout`'s contract holds (`ptr` from this allocator, freed
    // once, `size`/`align` as allocated), so the small-path classification below is
    // the one `alloc` made and the chosen arm frees the block on the path that
    // produced it.
    if size != 0 && crate::alloc::small_path_class(size, align).is_some() {
        unsafe { thread_free_classified::<P, B, true>(ptr) };
    } else {
        unsafe { thread_free_classified::<P, B, false>(ptr) };
    }
}

/// Frees a block whose size and alignment are compile-time constants.
///
/// The `LAYOUT_PROVES_SMALL` branch folds away during monomorphization when
/// `(SIZE, ALIGN)` resolves to a small size class.
///
/// # Safety
///
/// Same contract as [`thread_free_layout`]; `SIZE` and `ALIGN` must match the
/// original allocation layout.
#[inline(always)]
pub unsafe fn thread_free_sized<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const SIZE: usize,
    const ALIGN: usize,
>(
    ptr: *mut u8,
) {
    if const { SIZE != 0 && crate::alloc::const_route_small_class(SIZE, ALIGN).is_some() } {
        // SAFETY: `SIZE`/`ALIGN` statically resolve to a small size class.
        unsafe { thread_free_classified::<P, B, true>(ptr) };
    } else {
        // SAFETY: forwarded under `thread_free`'s unclassified contract.
        unsafe { thread_free_classified::<P, B, false>(ptr) };
    }
}

/// Frees storage for one value of type `T`, folding small-class classification
/// at compile time from `size_of::<T>()` and `align_of::<T>()`.
///
/// # Safety
///
/// Same contract as [`thread_free_layout`]; `ptr` must be null or have been
/// allocated for `T`'s layout under matching backend `B`.
#[inline(always)]
pub unsafe fn thread_free_typed<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    T,
>(
    ptr: *mut T,
) {
    if const {
        core::mem::size_of::<T>() != 0
            && crate::alloc::const_route_small_class(
                core::mem::size_of::<T>(),
                core::mem::align_of::<T>(),
            )
            .is_some()
    } {
        // SAFETY: `T`'s layout statically resolves to a small size class.
        unsafe { thread_free_classified::<P, B, true>(ptr.cast::<u8>()) };
    } else {
        // SAFETY: forwarded under `thread_free`'s unclassified contract.
        unsafe { thread_free_classified::<P, B, false>(ptr.cast::<u8>()) };
    }
}
