//! Conversion and collection traits for [`crate::scratch::AlignedVec`].

use super::ScratchElement;
use super::Vector;
use alloc::vec::Vec;
use core::mem::{ManuallyDrop, align_of, size_of};
use mnemosyne_core::region::policy::Policy;

impl<P: Policy, T: ScratchElement> Vector<T, P> {
    /// Consumes this buffer and returns its initialized data as a `Vec<T>`.
    ///
    /// Transfers process-owned storage when the layouts match and the allocation holds
    /// exactly the initialized elements. Otherwise, copies the elements.
    #[inline]
    pub fn into_vec(self) -> Vec<T> {
        if !Self::can_transfer(self.len, self.capacity) {
            return self.as_slice().to_vec();
        }
        let buffer = ManuallyDrop::new(self);
        // SAFETY: can_transfer establishes that the nonzero allocation uses the
        // global Vec<T> layout for this capacity. Its entire prefix is initialized
        // and ManuallyDrop transfers exclusive ownership to the returned Vec.
        unsafe { Vec::from_raw_parts(buffer.base, buffer.len, buffer.capacity) }
    }

    #[inline]
    fn can_transfer(len: usize, capacity: usize) -> bool {
        P::PROCESS
            && size_of::<T>() != 0
            && Self::ALLOCATION_ALIGNMENT == align_of::<T>()
            && len != 0
            && len == capacity
    }
}

impl<P: Policy, T: ScratchElement> From<&[T]> for Vector<T, P> {
    /// Creates an `AlignedVec<T>` by copying elements from a slice.
    ///
    /// Equivalent to [`crate::scratch::AlignedVec::from_slice`] and provided here to satisfy
    /// the standard `From<&[T]>` convention that lets `into()` calls work
    /// uniformly at conversion boundaries.
    #[inline]
    fn from(slice: &[T]) -> Self {
        Self::from_slice(slice)
    }
}

impl<P: Policy, T: ScratchElement> From<Vec<T>> for Vector<T, P> {
    /// Converts a `Vec<T>` into an exactly sized `AlignedVec<T>`.
    ///
    /// Transfers an exact-fit process allocation if its element alignment
    /// provides the required scratch alignment. Otherwise, copies the data.
    #[inline]
    fn from(v: Vec<T>) -> Self {
        if !Self::can_transfer(v.len(), v.capacity()) {
            return Self::from_slice(&v);
        }
        let (ptr, len, capacity) = v.into_raw_parts();
        Self {
            base: ptr,
            policy: P::INITIAL,
            len,
            capacity,
            _phantom: core::marker::PhantomData,
        }
    }
}

impl<P: Policy, T: ScratchElement> From<Vector<T, P>> for Vec<T> {
    /// Converts an `AlignedVec<T>` into a `Vec<T>` of initialized elements.
    ///
    /// Delegates to [`crate::scratch::AlignedVec::into_vec`].
    #[inline]
    fn from(v: Vector<T, P>) -> alloc::vec::Vec<T> {
        v.into_vec()
    }
}

impl<P: Policy, T: ScratchElement + PartialEq> PartialEq<alloc::vec::Vec<T>> for Vector<T, P> {
    #[inline]
    fn eq(&self, other: &alloc::vec::Vec<T>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<P: Policy, T: ScratchElement + PartialEq> PartialEq<Vector<T, P>> for alloc::vec::Vec<T> {
    #[inline]
    fn eq(&self, other: &Vector<T, P>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<P: Policy, T: ScratchElement + PartialEq, const N: usize> PartialEq<[T; N]> for Vector<T, P> {
    #[inline]
    fn eq(&self, other: &[T; N]) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<P: Policy, T: ScratchElement> core::convert::AsRef<[T]> for Vector<T, P> {
    #[inline]
    fn as_ref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<P: Policy, T: ScratchElement> core::convert::AsMut<[T]> for Vector<T, P> {
    #[inline]
    fn as_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<P: Policy, T: ScratchElement> core::borrow::Borrow<[T]> for Vector<T, P> {
    #[inline]
    fn borrow(&self) -> &[T] {
        self.as_slice()
    }
}

impl<P: Policy, T: ScratchElement> core::borrow::BorrowMut<[T]> for Vector<T, P> {
    #[inline]
    fn borrow_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<P: Policy, T: ScratchElement> core::iter::FromIterator<T> for Vector<T, P> {
    #[inline]
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let iter = iter.into_iter();
        let (lo, _) = iter.size_hint();
        let mut buf = Vector::with_capacity(lo);
        for item in iter {
            buf.push(item);
        }
        buf
    }
}

impl<P: Policy, T: ScratchElement> Extend<T> for Vector<T, P> {
    #[inline]
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        self.extend_from_iter(iter);
    }
}

impl<'a, P: Policy, T: ScratchElement> Extend<&'a T> for Vector<T, P> {
    #[inline]
    fn extend<I: IntoIterator<Item = &'a T>>(&mut self, iter: I) {
        let iter = iter.into_iter();
        let (lo, _) = iter.size_hint();
        if lo > 0 {
            self.reserve_capacity(self.len.saturating_add(lo));
        }
        for &item in iter {
            self.push(item);
        }
    }
}

impl<P: Policy, T: ScratchElement> From<Vector<T, P>> for alloc::boxed::Box<[T]> {
    /// Converts an `AlignedVec<T>` into a boxed slice.
    ///
    /// Uses the same layout check as [`crate::scratch::AlignedVec::into_vec`].
    #[inline]
    fn from(v: Vector<T, P>) -> alloc::boxed::Box<[T]> {
        v.into_vec().into_boxed_slice()
    }
}

impl<P: Policy, T: ScratchElement> From<alloc::boxed::Box<[T]>> for Vector<T, P> {
    /// Converts a boxed slice into an `AlignedVec<T>` using the same layout
    /// check as conversion from a `Vec<T>`.
    #[inline]
    fn from(b: alloc::boxed::Box<[T]>) -> Self {
        Self::from(b.into_vec())
    }
}

#[cfg(all(test, feature = "bytemuck"))]
mod tests {
    use super::*;
    use crate::scratch::AlignedVec;
    use alloc::boxed::Box;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Zeroable)]
    #[repr(C)]
    struct Wide([u32; 24]);

    #[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Zeroable)]
    #[repr(C, align(64))]
    struct CacheLine([u64; 8]);

    #[test]
    fn wide_element_layout_survives_growth_and_shrink() {
        let mut aligned = AlignedVec::from_slice(&[Wide([7; 24]); 3]);
        aligned.ensure_len(9);
        assert_eq!(aligned.as_ptr().addr() % 64, 0);
        assert_eq!(&aligned.as_slice()[..3], &[Wide([7; 24]); 3]);
        assert_eq!(&aligned.as_slice()[3..], &[Wide([0; 24]); 6]);
        aligned.shrink_to(4);
        assert_eq!(aligned.capacity(), 4);
        assert_eq!(aligned.as_slice()[3], Wide([0; 24]));
    }

    #[test]
    fn matching_vec_and_box_transfers_keep_the_allocation() {
        let value = CacheLine([17; 8]);
        let vec = alloc::vec![value; 4];
        let ptr = vec.as_ptr();
        let aligned = AlignedVec::from(vec);
        assert_eq!(aligned.as_ptr(), ptr);
        let boxed: Box<[CacheLine]> = aligned.into();
        assert_eq!(boxed.as_ptr(), ptr);
        let aligned = AlignedVec::from(boxed);
        assert_eq!(aligned.as_ptr(), ptr);
        let vec = aligned.into_vec();
        assert_eq!(vec.as_ptr(), ptr);
        assert_eq!(vec, [value; 4]);
    }

    #[test]
    fn spare_capacity_and_incompatible_layouts_use_exact_copies() {
        let value = CacheLine([21; 8]);
        let mut spare = Vec::with_capacity(12);
        spare.extend([value; 4]);
        let ptr = spare.as_ptr();
        let aligned = AlignedVec::from(spare);
        assert_ne!(aligned.as_ptr(), ptr);
        assert_eq!(aligned.capacity(), 4);
        let mut spare = AlignedVec::with_capacity(12);
        spare.extend_from_slice(&[value; 4]);
        let ptr = spare.as_ptr();
        let vec = spare.into_vec();
        assert_ne!(vec.as_ptr(), ptr);
        assert_eq!(vec.capacity(), 4);
        assert_eq!(vec, [value; 4]);

        let vec = alloc::vec![17u32; 4];
        let ptr = vec.as_ptr();
        let aligned = AlignedVec::from(vec);
        assert_ne!(aligned.as_ptr(), ptr);
        assert_eq!(aligned.as_ptr().addr() % 64, 0);
        assert_eq!(aligned.into_vec(), [17; 4]);
    }
}
