use super::{Layout, NonNull, Region, RegionError, Storage, layout};

// SAFETY: a moved region exclusively owns its storage and moves its
// transferable policy with it. Initialized values must be transferable.
unsafe impl<T: Send, const A: usize, P: Storage + Send> Send for Region<T, A, P> {}
// SAFETY: shared methods expose immutable metadata or a raw pointer.
// Access through that pointer must independently uphold aliasing.
unsafe impl<T: Sync, const A: usize, P: Storage + Sync> Sync for Region<T, A, P> {}

// Only the handle moves. The backing storage has a stable address.
impl<T, const A: usize, P: Storage + Unpin> Unpin for Region<T, A, P> {}

impl<T, const A: usize, P: Storage> Drop for Region<T, A, P> {
    #[inline]
    fn drop(&mut self) {
        if self.len != 0 && size_of::<T>() != 0 {
            let Ok(layout) = Self::layout(self.len) else {
                // The validated count is immutable. A later layout error
                // implies corrupted owner metadata. Never guess a layout.
                crate::abort::abort_on_corruption("invalid region length at release");
            };
            // SAFETY: this is the unique owner of the original provider
            // base and the same nonempty layout computed at construction.
            unsafe { release(&self.policy, self.base, layout) };
        }
    }
}

#[inline]
pub(super) fn acquire(
    policy: &impl Storage,
    requested: Layout,
) -> Result<NonNull<u8>, RegionError> {
    let layout = layout::backing(requested).ok_or(RegionError::InvalidLayout)?;
    if layout.size() == 0 {
        return Ok(layout.dangling_ptr());
    }
    // SAFETY: the validated backing layout is nonempty.
    NonNull::new(unsafe { policy.allocate::<false>(layout) })
        .ok_or(RegionError::AllocationFailed(layout))
}

/// # Safety
/// Pass the live original base from acquire and the same nonempty request once.
#[inline]
pub(super) unsafe fn release(policy: &impl Storage, base: NonNull<u8>, requested: Layout) {
    let Some(layout) = layout::backing(requested) else {
        crate::abort::abort_on_corruption("invalid region backing layout");
    };
    // SAFETY: the immutable request reproduces the exact acquisition layout.
    unsafe { policy.release(base.as_ptr(), layout) };
}
