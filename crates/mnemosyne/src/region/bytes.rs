//! Byte counts can include lane or guard space unrelated to an element count.
//! Keeping the validated request here avoids adding a word to typed Region.
//! Both forms use one backing calculation and retain the provider base.
use super::{Layout, NonNull, RegionError, layout, lifetime};

/// Fixed uninitialized bytes with runtime alignment and unique release rights.
///
/// Use this for byte layouts independent of the array length. Prefer
/// [`super::Region`] for typed arrays. Callers manage any initialized values,
/// including their destruction and thread affinity.
pub struct ByteRegion {
    base: NonNull<u8>,
    requested: Layout,
}

impl ByteRegion {
    /// Reserve exactly the requested usable bytes, with power-of-two alignment.
    /// Empty storage has an aligned dangling address and no allocation.
    ///
    /// # Errors
    /// Returns [`RegionError::InvalidLayout`] for invalid alignment or size
    /// and [`RegionError::AllocationFailed`] if the provider rejects the request.
    #[inline]
    pub fn try_new(bytes: usize, alignment: usize) -> Result<Self, RegionError> {
        let requested =
            Layout::from_size_align(bytes, alignment).map_err(|_| RegionError::InvalidLayout)?;
        let base = lifetime::acquire(requested)?;
        Ok(Self { base, requested })
    }

    /// Return the aligned start, which may be interior. Never free it directly.
    /// Raw accesses require a live owner, valid bounds and aliasing. Reads
    /// additionally require initialization.
    #[inline]
    pub fn as_ptr(&self) -> *mut u8 {
        layout::start(self.base, self.requested.align())
    }
}

// SAFETY: only raw storage moves and Mnemosyne supports remote release.
unsafe impl Send for ByteRegion {}
// SAFETY: shared access exposes no safe reads or writes to stored bytes.
unsafe impl Sync for ByteRegion {}

impl Drop for ByteRegion {
    #[inline]
    fn drop(&mut self) {
        if self.requested.size() != 0 {
            // SAFETY: this unique owner retains both original constructor inputs.
            unsafe { lifetime::release(self.base, self.requested) };
        }
    }
}
