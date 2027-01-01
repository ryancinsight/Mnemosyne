use super::{GlobalAlloc, Layout, Mnemosyne, NonNull, Region, RegionError, layout};

// SAFETY: a moved region exclusively owns its storage and Mnemosyne
// supports remote release. Initialized values must be transferable.
unsafe impl<T: Send, const A: usize> Send for Region<T, A> {}
// SAFETY: shared methods expose immutable metadata or a raw pointer.
// Access through that pointer must independently uphold aliasing.
unsafe impl<T: Sync, const A: usize> Sync for Region<T, A> {}

// Only the handle moves. The backing storage has a stable address.
impl<T, const A: usize> Unpin for Region<T, A> {}

impl<T, const A: usize> Drop for Region<T, A> {
    #[inline]
    fn drop(&mut self) {
        if self.len != 0 && size_of::<T>() != 0 {
            let Ok(layout) = Self::layout(self.len) else {
                // The validated count is immutable. A later layout error
                // implies corrupted owner metadata. Never guess a layout.
                mnemosyne_core::abort::abort_on_corruption("invalid region length at release");
            };
            // SAFETY: this is the unique owner of the original provider
            // base and the same nonempty layout computed at construction.
            unsafe { release(self.base, layout) };
        }
    }
}

#[inline]
pub(super) fn acquire(requested: Layout) -> Result<NonNull<u8>, RegionError> {
    let layout = layout::backing(requested).ok_or(RegionError::InvalidLayout)?;
    if layout.size() == 0 {
        return Ok(layout.dangling_ptr());
    }
    // SAFETY: the validated backing layout is nonempty.
    NonNull::new(unsafe { Mnemosyne.alloc(layout) }).ok_or(RegionError::AllocationFailed(layout))
}

/// # Safety
/// Pass the live original base from acquire and the same nonempty request once.
#[inline]
pub(super) unsafe fn release(base: NonNull<u8>, requested: Layout) {
    let Some(layout) = layout::backing(requested) else {
        mnemosyne_core::abort::abort_on_corruption("invalid region backing layout");
    };
    // SAFETY: the immutable request reproduces the exact acquisition layout.
    unsafe { Mnemosyne.dealloc(base.as_ptr(), layout) };
}
