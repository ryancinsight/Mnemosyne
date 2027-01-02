//! Allocation path for [`RawHeap`]: the small-class fast route, the
//! large/huge fallback, and the re-entrancy-aware `alloc_inner` dispatch.

use super::RawHeap;
use core::alloc::Layout;
use mnemosyne_core::AllocPolicy;
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::{
    HasSegmentPool, allocate_large_or_huge_initialized, initialize_allocated_bytes,
    is_valid_layout_alloc_request, small_path_class,
};

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> RawHeap<P, B> {
    /// Allocates through the large/huge path and applies the policy's
    /// byte initialization to the fresh block for requests without a usable
    /// small class and for reentrant allocations.
    ///
    /// # Safety
    ///
    /// `size`/`align` must form a valid allocation request already vetted by
    /// `is_valid_layout_alloc_request` (with `size` possibly adjusted upward
    /// to `max(size, align)`, which preserves validity for the large/huge
    /// path).
    #[inline]
    unsafe fn alloc_large_or_huge_init(size: usize, align: usize) -> *mut u8 {
        // SAFETY: by this function's contract `size`/`align` are a vetted
        // large/huge allocation request; `allocate_large_or_huge_initialized`
        // skips redundant zeroing on fresh OS-zeroed mappings and never
        // overwrites zero-init allocations with `POISON_ALLOC_BYTE`.
        unsafe {
            allocate_large_or_huge_initialized::<B>(
                size,
                align,
                P::ENABLE_POISONING,
                P::ZERO_INITIALIZE,
                P::POISON_ALLOC_BYTE,
            )
        }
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

        // SAFETY: by this function's `# Safety` contract and the gate above the
        // `UnsafeCell<ThreadAllocator>` is exclusively borrowable here.
        let alloc = unsafe { &mut *self.allocator.get() };
        // Active-page local fast pop mirrors `thread_alloc_checked`: no
        // `is_allocating` toggle on the hot path because it cannot re-enter.
        // SAFETY: `class` is a valid small size-class index.
        if let Some(page_ptr) = unsafe { *alloc.active_pages.get_unchecked(class) } {
            let page = page_ptr.as_ptr();
            // SAFETY: `page` is owned by this allocator; local free-list pop
            // never invokes user code or re-enters `self`.
            if let Some(block) =
                unsafe { mnemosyne_local::local_alloc::try_allocate_page_local::<P>(page) }
            {
                let ptr = block.as_ptr() as *mut u8;
                // SAFETY: `ptr` is a freshly allocated block for `class`.
                unsafe { initialize_allocated_bytes::<P>(ptr, adjusted_size) };
                return ptr;
            }
        }

        self.is_allocating.set(true);
        // SAFETY: `class` is a valid small size class; `is_allocating` guards
        // against re-entrant small-path use during cold allocation.
        let ptr = unsafe { alloc.alloc_cold::<P>(class) };
        self.is_allocating.set(false);

        if !ptr.is_null() {
            // SAFETY: `ptr` is the non-null block just returned by
            // `alloc_cold` for `class`, whose block size is at least
            // `adjusted_size`; initializing `adjusted_size` bytes stays within
            // it.
            unsafe { initialize_allocated_bytes::<P>(ptr, adjusted_size) };
        }
        ptr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mnemosyne_backend::MemoryBackendWrapper as Backend;
    use mnemosyne_core::{HardenedPolicy, SecurePolicy};

    #[test]
    fn large_and_huge_zero_init_preserves_zeroes_on_fresh_and_recycled_mappings() {
        #[cfg(miri)]
        let sizes = [20 * 1024usize];
        #[cfg(not(miri))]
        let sizes = [64 * 1024usize, 4 * 1024 * 1024];

        let hardened = RawHeap::<HardenedPolicy, Backend>::new();
        let secure = RawHeap::<SecurePolicy, Backend>::new();

        for size in sizes {
            let layout = Layout::from_size_align(size, 64).expect("valid layout");
            // SAFETY: valid layouts; pointers checked non-null before use.
            unsafe {
                let h_fresh = hardened.alloc(layout);
                assert!(!h_fresh.is_null());
                assert!(
                    core::slice::from_raw_parts(h_fresh, size)
                        .iter()
                        .all(|&b| b == 0),
                    "HardenedPolicy fresh alloc ({size} B) must be zeroed, not poisoned"
                );
                h_fresh.write_bytes(0xCC, size);
                hardened.free_owned_unchecked(h_fresh);

                let h_recycled = hardened.alloc(layout);
                assert!(!h_recycled.is_null());
                assert!(
                    core::slice::from_raw_parts(h_recycled, size)
                        .iter()
                        .all(|&b| b == 0),
                    "HardenedPolicy recycled alloc ({size} B) must be zeroed"
                );
                hardened.free_owned_unchecked(h_recycled);

                let s_fresh = secure.alloc(layout);
                assert!(!s_fresh.is_null());
                assert!(
                    core::slice::from_raw_parts(s_fresh, size)
                        .iter()
                        .all(|&b| b == 0),
                    "SecurePolicy fresh alloc ({size} B) must be zeroed, not poisoned"
                );
                s_fresh.write_bytes(0x55, size);
                secure.free_owned_unchecked(s_fresh);

                let s_recycled = secure.alloc(layout);
                assert!(!s_recycled.is_null());
                assert!(
                    core::slice::from_raw_parts(s_recycled, size)
                        .iter()
                        .all(|&b| b == 0),
                    "SecurePolicy recycled alloc ({size} B) must be zeroed"
                );
                secure.free_owned_unchecked(s_recycled);
            }
        }
    }
}
