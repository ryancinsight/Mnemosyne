//! Typed regions support both uninitialized and fully initialized ownership.
//! Fixed uninitialized storage with a stable address and a single release
//! policy. The owner retains the provider base and element count. Layout
//! derivation and aligned access share the same const specialization.
mod initialized;
pub use initialized::RegionSlice;
mod bytes;
mod layout;
pub use bytes::ByteRegion;
mod lifetime;

pub mod backing;
pub mod policy;
use core::{alloc::Layout, marker::PhantomData, mem::ManuallyDrop, ptr::NonNull};
use policy::{Policy, Process, Storage};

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
/// use mnemosyne_core::region::Region;
/// let slots = Region::<usize, 64>::new(3);
/// assert_eq!(slots.as_ptr().addr() % 64, 0);
/// // SAFETY: slot 2 is in bounds and the only access is through this owner.
/// unsafe {
///     slots.as_ptr().add(2).write(37);
///     assert_eq!(slots.as_ptr().add(2).read(), 37);
/// }
/// ```
pub struct Region<T, const MIN_ALIGN: usize = 1, P: Storage = Process> {
    policy: P,
    base: NonNull<u8>,
    len: usize,
    owns: PhantomData<T>,
}

impl<T, const MIN_ALIGN: usize, P: Storage> Region<T, MIN_ALIGN, P> {
    /// Reserve storage or report the layout or provider failure.
    #[inline]
    pub fn try_new(len: usize) -> Result<Self, RegionError>
    where
        P: Policy,
    {
        Self::try_new_in(len, P::INITIAL)
    }
    /// Allocate with the supplied policy, retaining it for release.
    #[inline]
    pub fn try_new_in(len: usize, policy: P) -> Result<Self, RegionError> {
        let layout = Self::layout(len)?;
        let base = lifetime::acquire(&policy, layout)?;
        Ok(Self {
            policy,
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
    pub fn new(len: usize) -> Self
    where
        P: Policy,
    {
        Self::new_in(len, P::INITIAL)
    }

    /// Reserve storage with a specific policy.
    ///
    /// # Panics
    /// Panics on invalid alignment or unrepresentable layout.
    #[inline]
    pub fn new_in(len: usize, policy: P) -> Self {
        match Self::try_new_in(len, policy) {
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

    /// Transfer the original allocation, count and allocator together.
    /// The caller takes responsibility for releasing this allocation.
    #[inline]
    pub fn into_raw_parts(self) -> (NonNull<u8>, usize, P) {
        let owner = ManuallyDrop::new(self);
        // SAFETY: the owner cannot drop. Move out its policy exactly once.
        (owner.base, owner.len, unsafe {
            core::ptr::read(&owner.policy)
        })
    }
    /// Restore the sole release right from [Self::into_raw_parts].
    ///
    /// # Safety
    /// Supply the original unmodified parts exactly once, with identical
    /// type and alignment, after ending any outstanding access.
    #[inline]
    pub unsafe fn from_raw_parts(base: NonNull<u8>, len: usize, policy: P) -> Self {
        Self {
            base,
            len,
            policy,
            owns: PhantomData,
        }
    }
}
