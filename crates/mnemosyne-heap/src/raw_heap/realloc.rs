//! Reallocation path for [`RawHeap`]: the grow/shrink dispatch and the
//! in-place `can_reuse_allocation` decision that avoids a copy when the
//! existing block already satisfies the new layout.

use super::RawHeap;
use core::alloc::Layout;
use mnemosyne_core::{AllocPolicy, constants::ALLOC_PAGE_BYTES, size_class::class_to_size};
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::{
    HasSegmentPool, ensure_options_initialized, is_valid_layout_alloc_request, small_path_class,
};

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> RawHeap<P, B> {
    /// # Safety
    ///
    /// `ptr` must be null or a live block previously returned by this
    /// `RawHeap` under `layout`, not yet freed; `layout` must be the layout
    /// it was allocated with. `new_layout` must be a valid layout for the
    /// requested replacement block with the same alignment. The supplied
    /// usable size must be the capacity of the live source block (zero for
    /// a null pointer). The allocator must be exclusively
    /// accessible (brand-confined to one thread).
    #[inline(always)]
    pub(crate) unsafe fn realloc_owned_unchecked(
        &self,
        ptr: *mut u8,
        layout: Layout,
        new_layout: Layout,
        usable_size: usize,
    ) -> *mut u8 {
        ensure_options_initialized();
        let new_size = new_layout.size();
        if new_size == 0 {
            if !ptr.is_null() {
                // SAFETY: zero-realloc frees the block. `ptr` is a live block
                // of this heap per the `# Safety` contract, satisfying
                // `free_owned_unchecked`.
                unsafe { self.free_owned_unchecked(ptr) };
            }
            return core::ptr::null_mut();
        }
        if P::MAX_ALLOC_SIZE_LIMIT != 0 && new_size > P::MAX_ALLOC_SIZE_LIMIT {
            return core::ptr::null_mut();
        }
        if ptr.is_null() {
            return self.alloc(new_layout);
        }

        if Self::can_reuse_allocation(layout, new_size, usable_size) {
            return ptr;
        }

        let new_ptr = self.alloc(new_layout);
        if new_ptr.is_null() {
            return core::ptr::null_mut();
        }

        // SAFETY: `ptr` is the live old block of at least `layout.size()`
        // bytes and `new_ptr` is the freshly allocated block of at least
        // `new_size` bytes; the two allocations are distinct so the copy of
        // `min(layout.size(), new_size)` bytes is non-overlapping and in
        // bounds of both. The old block is then freed (still live and owned).
        unsafe {
            core::ptr::copy_nonoverlapping(ptr, new_ptr, core::cmp::min(layout.size(), new_size));
            self.free_owned_unchecked(ptr);
        }
        new_ptr
    }

    #[inline(always)]
    fn can_reuse_allocation(layout: Layout, new_size: usize, usable_size: usize) -> bool {
        let align = layout.align();
        if P::ZERO_INITIALIZE
            || P::ENABLE_POISONING
            || new_size > usable_size
            || (P::MAX_ALLOC_SIZE_LIMIT != 0 && new_size > P::MAX_ALLOC_SIZE_LIMIT)
            || !is_valid_layout_alloc_request(new_size, align)
        {
            return false;
        }

        let new_class = small_path_class(new_size, align);
        if let Some(old_class) = small_path_class(layout.size(), align) {
            return new_class.is_some()
                && new_size >= layout.size() / 2
                && new_size <= class_to_size(old_class);
        }

        if new_size > layout.size() {
            return true;
        }
        if new_class.is_some() {
            return false;
        }

        let adjusted_size = new_size.max(align);
        let page_rounded = (adjusted_size + ALLOC_PAGE_BYTES - 1) & !(ALLOC_PAGE_BYTES - 1);
        page_rounded >= usable_size
    }
}
