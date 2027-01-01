//! A fixed length owner for consumers that cannot expose raw pointers.
//! The construction guard alone tracks partial initialization. A completed
//! slice needs only the original Region, including for remote destruction.
use super::{Policy, Process, Region, Storage};
use core::{
    fmt,
    ops::{Deref, DerefMut},
    ptr, slice,
};

/// A contiguous, initialized slice released through its retained policy.
///
/// Unlike a borrowed slice, this owns the elements. Unlike a growing vector,
/// the storage never moves. Construction and cloning allocate backing storage once for a
/// nonempty, nonzero byte extent. Element constructors may allocate independently.
#[repr(transparent)]
pub struct RegionSlice<T, P: Storage = Process>(Region<T, 1, P>);

struct Prefix<'a, T, P: Storage> {
    region: &'a Region<T, 1, P>,
    initialized: usize,
}

impl<T, P: Storage> Drop for Prefix<'_, T, P> {
    fn drop(&mut self) {
        // SAFETY: the count advances only after a successful write. No
        // references to the prefix escape the exclusive construction phase.
        unsafe {
            ptr::drop_in_place(ptr::slice_from_raw_parts_mut(
                self.region.as_ptr(),
                self.initialized,
            ))
        }
    }
}

impl<T, P: Storage> RegionSlice<T, P> {
    /// Initialize elements in ascending order. A panic drops the completed
    /// prefix before the original region releases its allocation.
    ///
    /// # Panics
    /// Panics if the layout is unrepresentable or the initializer panics.
    #[inline]
    pub fn from_fn(len: usize, make: impl FnMut(usize) -> T) -> Self
    where
        P: Policy,
    {
        Self::from_fn_in(len, make, P::INITIAL)
    }
    /// Initialize a slice using an explicitly supplied allocation policy.
    ///
    /// # Panics
    /// Panics on an unrepresentable layout or if the initializer panics.
    #[inline]
    pub fn from_fn_in(len: usize, mut make: impl FnMut(usize) -> T, policy: P) -> Self {
        let region = Region::<T, 1, P>::new_in(len, policy);
        let mut guard = Prefix {
            region: &region,
            initialized: 0,
        };
        for i in 0..len {
            let item = make(i);
            // SAFETY: index i is the next unwritten slot of a validated
            // array of len elements. No reference aliases its storage.
            unsafe { region.as_ptr().add(i).write(item) };
            guard.initialized += 1;
        }
        core::mem::forget(guard);
        Self(region)
    }
}

impl<T, P: Storage> Deref for RegionSlice<T, P> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &[T] {
        // SAFETY: construction initialized every slot. Region also supplies
        // an aligned non-null pointer for empty and zero-sized slices.
        unsafe { slice::from_raw_parts(self.0.as_ptr(), self.0.len()) }
    }
}
impl<T, P: Storage> DerefMut for RegionSlice<T, P> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: exclusive access to the sole owner covers all live elements.
        unsafe { slice::from_raw_parts_mut(self.0.as_ptr(), self.0.len()) }
    }
}
impl<T, P: Storage> Drop for RegionSlice<T, P> {
    fn drop(&mut self) {
        // SAFETY: the slice is fully initialized and uniquely held. Field
        // drop then releases the region, including during unwinding.
        unsafe { ptr::drop_in_place(&mut **self) }
    }
}
impl<T: Clone, P: Storage + Clone> Clone for RegionSlice<T, P> {
    fn clone(&self) -> Self {
        Self::from_fn_in(self.len(), |i| self[i].clone(), self.0.policy.clone())
    }
}
impl<T: fmt::Debug, P: Storage> fmt::Debug for RegionSlice<T, P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self[..].fmt(f)
    }
}
impl<T: PartialEq, P: Storage> PartialEq for RegionSlice<T, P> {
    fn eq(&self, other: &Self) -> bool {
        self[..] == other[..]
    }
}
impl<T: Eq, P: Storage> Eq for RegionSlice<T, P> {}
