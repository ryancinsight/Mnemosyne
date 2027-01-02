//! Byte counts can include lane or guard space unrelated to an element count.
//! Keeping the validated request here avoids adding a word to typed Region.
//! Both forms use one backing calculation and retain the provider base.
use super::{Layout, NonNull, Policy, Process, RegionError, Storage, layout, lifetime};

/// Fixed uninitialized bytes with runtime alignment and unique release rights.
///
/// Use this for byte layouts independent of the array length. Prefer
/// [`super::Region`] for typed arrays. Callers manage any initialized values,
/// including their destruction and thread affinity.
pub struct ByteRegion<P: Storage = Process> {
    policy: P,
    base: NonNull<u8>,
    requested: Layout,
}

impl<P: Storage> ByteRegion<P> {
    /// Reserve exactly the requested usable bytes, with power-of-two alignment.
    /// Empty storage has an aligned dangling address and no allocation.
    ///
    /// # Errors
    /// Returns [`RegionError::InvalidLayout`] for invalid alignment or size
    /// and [`RegionError::AllocationFailed`] if the provider rejects the request.
    #[inline]
    pub fn try_new(bytes: usize, alignment: usize) -> Result<Self, RegionError>
    where
        P: Policy,
    {
        Self::try_new_in(bytes, alignment, P::INITIAL)
    }
    /// Reserve bytes with the supplied allocator and retain the full layout.
    #[inline]
    pub fn try_new_in(bytes: usize, alignment: usize, policy: P) -> Result<Self, RegionError> {
        let requested =
            Layout::from_size_align(bytes, alignment).map_err(|_| RegionError::InvalidLayout)?;
        let base = lifetime::acquire(&policy, requested)?;
        Ok(Self {
            policy,
            base,
            requested,
        })
    }

    /// Return the aligned start, which may be interior. Never free it directly.
    /// Raw accesses require a live owner, valid bounds and aliasing. Reads
    /// additionally require initialization.
    #[inline]
    pub fn as_ptr(&self) -> *mut u8 {
        layout::start(self.base, self.requested.align())
    }
}

// SAFETY: only raw storage moves and the policy is transferable.
unsafe impl<P: Storage + Send> Send for ByteRegion<P> {}
// SAFETY: shared access exposes no safe reads or writes to stored bytes.
unsafe impl<P: Storage + Sync> Sync for ByteRegion<P> {}

impl<P: Storage> Drop for ByteRegion<P> {
    #[inline]
    fn drop(&mut self) {
        if self.requested.size() != 0 {
            // SAFETY: this unique owner retains both original constructor inputs.
            unsafe { lifetime::release(&self.policy, self.base, self.requested) };
        }
    }
}
