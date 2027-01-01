//! The standard traits [`crate::scratch::AlignedVec`] implements.
//!
//! Derives cannot produce these: the buffer is a raw owning pointer, so
//! `Clone` copies the initialized elements, `PartialEq` compares the initialized
//! prefix, and `Debug` prints that prefix rather than the pointer.

use super::ScratchElement;
use super::Vector;
use mnemosyne_core::region::policy::Policy;

impl<P: Policy, T: ScratchElement> Drop for Vector<T, P> {
    fn drop(&mut self) {
        if let Some(layout) = Self::layout_for(self.capacity) {
            // SAFETY: a nonempty layout means `self.base` came from `alloc`/`realloc`
            // with `layout_for(self.capacity)`, and `capacity` tracks the most
            // recent (re)allocation, so `layout` matches the live allocation's
            // size and alignment exactly. `ScratchElement` types are non-`Drop`
            // POD, so freeing the raw bytes leaks nothing.
            unsafe {
                self.policy.release(self.base.cast(), layout);
            }
        }
    }
}

impl<P: Policy, T: ScratchElement + core::fmt::Debug> core::fmt::Debug for Vector<T, P> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.as_slice().iter()).finish()
    }
}

impl<P: Policy, T: ScratchElement> Clone for Vector<T, P> {
    fn clone(&self) -> Self {
        Self::from_slice(self.as_slice())
    }

    fn clone_from(&mut self, source: &Self) {
        if self.capacity == source.len {
            self.clear();
            self.extend_from_slice(source.as_slice());
        } else {
            *self = source.clone();
        }
    }
}

impl<P: Policy, T: ScratchElement> Default for Vector<T, P> {
    #[inline]
    fn default() -> Self {
        Self::dangling()
    }
}

impl<P: Policy, T: ScratchElement + PartialEq> PartialEq for Vector<T, P> {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<P: Policy, T: ScratchElement + PartialEq> PartialEq<[T]> for Vector<T, P> {
    fn eq(&self, other: &[T]) -> bool {
        self.as_slice() == other
    }
}

impl<P: Policy, T: ScratchElement + Eq> Eq for Vector<T, P> {}

impl<P: Policy, T: ScratchElement + PartialOrd> PartialOrd for Vector<T, P> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        self.as_slice().partial_cmp(other.as_slice())
    }
}

impl<P: Policy, T: ScratchElement + Ord> Ord for Vector<T, P> {
    #[inline]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.as_slice().cmp(other.as_slice())
    }
}

impl<P: Policy, T: ScratchElement + core::hash::Hash> core::hash::Hash for Vector<T, P> {
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.as_slice().hash(state);
    }
}

// SAFETY: `AlignedVec` uniquely owns its heap buffer with no aliasing or shared
// ownership, so moving it to another thread is sound when both element and allocator
// implement Send.
unsafe impl<P: Policy + Send, T: ScratchElement + Send> Send for Vector<T, P> {}

// SAFETY: every shared path through `&AlignedVec<T>` — `as_slice`, `Deref` —
// yields `&[T]` and nothing else, so a shared reference grants no way to reach
// the owning `*mut T` mutably. Sharing one across threads is therefore exactly
// as sound as sharing `&[T]`, with both T and the policy Sync.
unsafe impl<P: Policy + Sync, T: ScratchElement + Sync> Sync for Vector<T, P> {}

impl<P: Policy, T: ScratchElement> core::ops::Deref for Vector<T, P> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<P: Policy, T: ScratchElement> core::ops::DerefMut for Vector<T, P> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}
