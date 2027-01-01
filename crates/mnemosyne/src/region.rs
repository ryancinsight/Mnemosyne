//! Fixed uninitialized storage with a stable address and a single release
//! policy. The owner retains the provider base and element count. Layout
//! derivation and aligned access share the same const specialization.
mod layout;
mod lifetime;

use crate::Mnemosyne;
use core::{
    alloc::{GlobalAlloc, Layout},
    marker::PhantomData,
    mem::ManuallyDrop,
    ptr::NonNull,
};

/// Failure before any element becomes accessible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionError {
    /// Invalid minimum alignment or unrepresentable array or backing layout.
    InvalidLayout,
    /// The provider could not supply the given backing layout.
    AllocationFailed(Layout),
}

/// Owns fixed storage for `len` elements, aligned to at least `MIN_ALIGN` bytes.
///
/// This owner releases bytes only. The caller tracks initialization and
/// destroys live elements before releasing the storage. Empty and zero-sized
/// arrays use an aligned dangling address and make no allocation. Moving
/// the handle never moves the storage.
///
/// ```
/// use mnemosyne::Region;
/// let slots = Region::<usize, 64>::new(3);
/// assert_eq!(slots.as_ptr().addr() % 64, 0);
/// // SAFETY: slot 2 is in bounds and the only access is through this owner.
/// unsafe {
///     slots.as_ptr().add(2).write(37);
///     assert_eq!(slots.as_ptr().add(2).read(), 37);
/// }
/// ```
pub struct Region<T, const MIN_ALIGN: usize = 1> {
    base: NonNull<u8>,
    len: usize,
    owns: PhantomData<T>,
}

impl<T, const MIN_ALIGN: usize> Region<T, MIN_ALIGN> {
    /// Reserve storage or report the layout or provider failure.
    #[inline]
    pub fn try_new(len: usize) -> Result<Self, RegionError> {
        let layout = Self::layout(len)?;
        let base = if layout.size() == 0 {
            layout.dangling_ptr()
        } else {
            // SAFETY: layout is valid and nonempty. A failed request
            // produces no owner. The original base survives until drop.
            NonNull::new(unsafe { Mnemosyne.alloc(layout) })
                .ok_or(RegionError::AllocationFailed(layout))?
        };
        Ok(Self {
            base,
            len,
            owns: PhantomData,
        })
    }

    /// Reserve storage, invoking the allocation error handler on exhaustion.
    ///
    /// # Panics
    /// Panics on invalid alignment or unrepresentable layout.
    #[inline]
    pub fn new(len: usize) -> Self {
        match Self::try_new(len) {
            Ok(region) => region,
            Err(RegionError::InvalidLayout) => panic!("invalid Mnemosyne region layout"),
            Err(RegionError::AllocationFailed(layout)) => alloc::alloc::handle_alloc_error(layout),
        }
    }

    /// Address of the first slot. Raw accesses require a live region,
    /// in-bounds indices and valid aliasing. Reads require initialization.
    /// The address can be interior and must never be freed directly.
    #[inline]
    pub fn as_ptr(&self) -> *mut T {
        Self::start(self.base)
    }

    /// Logical element count, including zero-sized elements.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the logical element count is zero.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    // Shared retains one allocation per control block. Its strong count
    // supplies the ownership protocol and its element count is always one.
    #[inline]
    pub(crate) fn into_base(self) -> NonNull<u8> {
        ManuallyDrop::new(self).base
    }

    /// # Safety
    /// Recover a sole release right from into_base with identical type,
    /// alignment and length, exactly once.
    #[inline]
    pub(crate) unsafe fn from_base(base: NonNull<u8>, len: usize) -> Self {
        Self {
            base,
            len,
            owns: PhantomData,
        }
    }
}
