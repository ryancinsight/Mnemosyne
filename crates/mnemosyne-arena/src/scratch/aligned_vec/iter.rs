//! Iterator traits for [`crate::scratch::AlignedVec`].

use super::ScratchElement;
use super::Vector;
use mnemosyne_core::region::policy::Policy;

/// Consuming iterator that moves elements out of an `AlignedVec<T>`.
///
/// Created by [`crate::scratch::AlignedVec::into_iter`] via the [`IntoIterator`] impl.
/// Iterates the initialized elements in order; the remaining tail is freed
/// when the iterator is dropped.
pub struct OwningIter<T: ScratchElement, P: Policy> {
    vec: Vector<T, P>,
    pos: usize,
}

impl<P: Policy, T: ScratchElement> Iterator for OwningIter<T, P> {
    type Item = T;

    #[inline]
    fn next(&mut self) -> Option<T> {
        if self.pos < self.vec.len() {
            // SAFETY: `pos < len` guarantees the element at `pos` is
            // initialized. `T: ScratchElement: Copy` means reading (and
            // logically moving) it by copy is sound; no destructor runs.
            let value = unsafe { *self.vec.payload().add(self.pos) };
            self.pos += 1;
            Some(value)
        } else {
            None
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.vec.len() - self.pos;
        (remaining, Some(remaining))
    }
}

impl<P: Policy, T: ScratchElement> ExactSizeIterator for OwningIter<T, P> {}
impl<P: Policy, T: ScratchElement> core::iter::FusedIterator for OwningIter<T, P> {}

impl<P: Policy, T: ScratchElement> core::iter::DoubleEndedIterator for OwningIter<T, P> {
    #[inline]
    fn next_back(&mut self) -> Option<T> {
        let end = self.vec.len();
        if self.pos < end {
            // Logically pop from the back by reducing len.
            // SAFETY: `end - 1 < self.vec.len()` — initialized; T: Copy.
            let new_end = end - 1;
            // SAFETY: `new_end <= capacity`; element at `new_end` is initialized.
            unsafe { self.vec.set_len_unchecked(new_end) };
            let val = unsafe { core::ptr::read(self.vec.payload().add(new_end)) };
            Some(val)
        } else {
            None
        }
    }
}

impl<P: Policy, T: ScratchElement> IntoIterator for Vector<T, P> {
    type Item = T;
    type IntoIter = OwningIter<T, P>;

    #[inline]
    fn into_iter(self) -> OwningIter<T, P> {
        OwningIter { vec: self, pos: 0 }
    }
}

impl<'a, P: Policy, T: ScratchElement> IntoIterator for &'a Vector<T, P> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;

    #[inline]
    fn into_iter(self) -> core::slice::Iter<'a, T> {
        self.as_slice().iter()
    }
}

impl<'a, P: Policy, T: ScratchElement> IntoIterator for &'a mut Vector<T, P> {
    type Item = &'a mut T;
    type IntoIter = core::slice::IterMut<'a, T>;

    #[inline]
    fn into_iter(self) -> core::slice::IterMut<'a, T> {
        self.as_mut_slice().iter_mut()
    }
}
