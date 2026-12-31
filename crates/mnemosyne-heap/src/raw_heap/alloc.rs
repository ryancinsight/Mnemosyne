//! Allocation path for [`RawHeap`]: the small-class fast route, the
//! large/huge fallback, and the re-entrancy-aware `alloc_inner` dispatch.

use super::RawHeap;
use super::state::AllocatingGuard;
use core::alloc::Layout;
use mnemosyne_core::AllocPolicy;
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::{
    HasSegmentPool, allocate_large_or_huge_with_freshness, ensure_options_initialized,
    initialize_allocated_bytes, is_valid_layout_alloc_request, small_path_class,
};

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> RawHeap<P, B> {
    /// Allocates through the large/huge path and applies the policy's
    /// byte initialization to the fresh block for requests without a usable
    /// small class and for reentrant allocations.
    ///
    /// Skips eager zero-filling on fresh demand-zeroed OS mappings when
    /// `P::ZERO_INITIALIZE` is set.
    ///
    /// # Safety
    ///
    /// `size`/`align` must form a valid allocation request already vetted by
    /// `is_valid_layout_alloc_request` (with `size` possibly adjusted upward
    /// to `max(size, align)`, which preserves validity for the large/huge
    /// path).
    #[cold]
    #[inline(never)]
    unsafe fn alloc_large_or_huge_init(size: usize, align: usize) -> *mut u8 {
        ensure_options_initialized();
        // SAFETY: by this function's contract `size`/`align` are a vetted
        // large/huge allocation request.
        let (ptr, is_fresh) =
            unsafe { allocate_large_or_huge_with_freshness::<B>(size, align, P::ENABLE_POISONING) };
        if !ptr.is_null() {
            if P::ZERO_INITIALIZE {
                if !is_fresh {
                    // SAFETY: `ptr` is a recycled `size`-byte block.
                    unsafe { core::ptr::write_bytes(ptr, 0, size) };
                }
            } else {
                // SAFETY: `ptr` is the non-null `size`-byte block just returned
                // by `allocate_large_or_huge_with_freshness`; initializing
                // exactly `size` bytes stays within it.
                unsafe { initialize_allocated_bytes::<P>(ptr, size) };
            }
        }
        ptr
    }

    #[cold]
    #[inline(never)]
    unsafe fn alloc_small_cold(&self, class: usize) -> *mut u8 {
        ensure_options_initialized();
        let _guard = AllocatingGuard::enter(&self.is_allocating);
        // SAFETY: caller confirmed `!self.is_allocating.get()` and exclusive
        // thread-confined heap access; the guard lowers the flag on unwind.
        let alloc = unsafe { &mut *self.allocator.get() };
        // SAFETY: `class` is a validated small size class.
        unsafe { alloc.alloc_cold::<P>(class) }
    }

    /// # Safety
    ///
    /// No other borrow of the `UnsafeCell<ThreadAllocator>` may be live
    /// across this call (the allocator is exclusively borrowed here), and
    /// no other thread may access this `RawHeap` concurrently — both
    /// guaranteed by the brand-based thread-confinement on `Heap`.
    #[inline(always)]
    pub(super) unsafe fn alloc_inner(&self, layout: Layout) -> *mut u8 {
        let size = layout.size();
        let align = layout.align();
        if !is_valid_layout_alloc_request(size, align) {
            return core::ptr::null_mut();
        }
        // Per-policy allocation size limit (zero means no limit beyond the global ceiling).
        if P::MAX_ALLOC_SIZE_LIMIT != 0 && size > P::MAX_ALLOC_SIZE_LIMIT {
            return core::ptr::null_mut();
        }
        let adjusted_size = core::cmp::max(size, align);
        let Some(class) = small_path_class(size, align) else {
            // SAFETY: The request was validated above and adjusting the size
            // to at least the alignment preserves that validity.
            return unsafe { Self::alloc_large_or_huge_init(adjusted_size, align) };
        };

        // Gate before borrowing: reading it through a `&mut` formed here would
        // be the aliasing the gate exists to reject.
        if self.is_allocating.get() {
            // SAFETY: re-entrant alloc (the allocator is mid-operation);
            // serve from the large/huge path with the validated
            // `adjusted_size`/`align`, avoiding re-borrowing the small path.
            return unsafe { Self::alloc_large_or_huge_init(adjusted_size, align) };
        }

        // Guard-free active-page fast path: touches only local page metadata
        // and never calls external hooks or backend routines.
        // SAFETY: gate is false and `RawHeap` is thread-confined.
        let mut ptr = unsafe { (&mut *self.allocator.get()).try_alloc_class_fast::<P>(class) };
        if ptr.is_null() {
            // SAFETY: `class` is valid and gate is false.
            ptr = unsafe { self.alloc_small_cold(class) };
        }

        if !ptr.is_null() {
            // SAFETY: `ptr` is the non-null block just returned for `class`,
            // whose block size is at least `adjusted_size`; initializing
            // `adjusted_size` bytes stays within it.
            unsafe { initialize_allocated_bytes::<P>(ptr, adjusted_size) };
        }
        ptr
    }
}
