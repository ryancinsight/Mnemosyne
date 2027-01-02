//! Borrow entry points for [`super::ScratchPool`]: the depth-tracked
//! `borrow_slot` dispatch, the safe `with_scratch`/`with_scratch_bounded`
//! wrappers, and the unsafe `with_scratch_uninit` raw-pointer variant.
//!
//! All three forms share the RAII `BorrowGuard` defined at module level
//! (SSOT) to restore `borrow_depth` on unwind. The divergence point is the
//! `PROVISION` const-param that controls whether the high-water mark is
//! updated.

use super::super::aligned_vec::Vector;
use super::super::element::ScratchElement;
use super::{MAX_POOL_SLOTS, Pool};
use core::cell::Cell;
use mnemosyne_core::region::policy::Policy;

/// RAII guard that restores `borrow_depth` to its pre-borrow value on drop.
///
/// Using a named type rather than a closure (a) documents the invariant at the
/// definition site, (b) is the SSOT for the restore logic shared by
/// `borrow_slot` and `with_scratch_uninit`, and (c) unwind-safe: `drop` runs
/// whether the closure returns normally or panics, matching the expected
/// "depth is always restored" guarantee.
pub(super) struct BorrowGuard<'a> {
    depth: &'a Cell<u8>,
    original: u8,
}

impl<'a> BorrowGuard<'a> {
    /// During maintenance even a synchronous allocation observer must
    /// not borrow a slot whose owner is being resized or released.
    #[inline]
    pub(super) fn maintenance(depth: &'a Cell<u8>) -> Self {
        let original = depth.replace(MAX_POOL_SLOTS as u8);
        Self { depth, original }
    }
    #[inline]
    fn enter(depth: &'a Cell<u8>, original: u8) -> Self {
        depth.set(original + 1);
        Self { depth, original }
    }
}

impl Drop for BorrowGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.depth.set(self.original);
    }
}

impl<P: Policy, T: ScratchElement> Pool<T, P> {
    /// Provides a mutable aligned scratch slice of **exactly** `n` elements
    /// to the closure. Borrow depth is released when the closure returns.
    ///
    /// If a pool slot is available, the closure receives a direct `&mut [T]`
    /// into the pooled buffer (zero-copy). If all slots are exhausted (nested
    /// recursive calls), a temporary buffer is allocated instead.
    #[inline]
    pub fn with_scratch<R>(&self, n: usize, f: impl FnOnce(&mut [T]) -> R) -> R {
        self.borrow_slot::<false, R>(n, f)
    }

    /// Like [`with_scratch`](Self::with_scratch), but records the request for
    /// [`release`](Self::release).
    ///
    /// Each slot retains the largest admitted request since reset. A
    /// later [`release`] may reclaim everything a slot holds above it. The
    /// two forms share the slot storage, so a pool can be driven through
    /// either (or both) — only the provisions differ.
    ///
    /// # Panics
    ///
    /// An unrepresentable layout panics before changing the provision.
    /// If `f` panics, the admitted request still counts. Both unwind paths
    /// restore the previous borrow depth.
    ///
    /// [`release`]: Self::release
    /// [`with_scratch`]: Self::with_scratch
    #[inline]
    pub fn with_scratch_bounded<R>(&self, n: usize, f: impl FnOnce(&mut [T]) -> R) -> R {
        self.borrow_slot::<true, R>(n, f)
    }

    /// Shared implementation for [`with_scratch`] and [`with_scratch_bounded`].
    ///
    /// `PROVISION` is a compile-time constant: when `false` the provision
    /// tracking branch is eliminated by the optimizer and the two public forms
    /// have identical hot-path machine code, differing only in the
    /// cold-provision-update path.
    #[inline]
    pub(super) fn borrow_slot<const PROVISION: bool, R>(
        &self,
        n: usize,
        f: impl FnOnce(&mut [T]) -> R,
    ) -> R {
        let depth = self.borrow_depth.get();
        if depth < MAX_POOL_SLOTS as u8 {
            let _guard = BorrowGuard::enter(&self.borrow_depth, depth);
            let idx = depth as usize;
            // SAFETY: exclusive access guaranteed by borrow_depth tracking.
            // Each nesting level gets its own slot index.
            let vec = unsafe { &mut *self.slots[idx].get() };
            if n > vec.len() {
                // Both paths use geometric growth so scratch reuse stays
                // amortized (an exact-growth variant for the bounded path was
                // rejected — it drops amortized doubling). The bounded path's
                // provision is enforced by quiescent `release`
                // (`shrink_to(provision)`), not by narrowing growth here.
                vec.ensure_len(n);
                // Republish this slot's capacity to its mirror. Reading it
                // back through the live exclusive `vec` is the reborrow the
                // accessors themselves must not perform, so every slot keeps a
                // figure readable from outside the `UnsafeCell`.
                self.slot_capacities[idx].set(vec.capacity());
            }
            debug_assert!(
                self.slot_capacities[idx].get() == vec.capacity(),
                "slot capacity mirror drifted from the slot's actual capacity"
            );
            debug_assert_eq!(
                vec.as_mut_ptr() as usize % T::ALIGN_BYTES,
                0,
                "Scratch buffer not aligned to {} bytes",
                T::ALIGN_BYTES
            );
            // Return exactly `n` elements (not the full buffer).
            let slice = &mut vec.as_mut_slice()[..n];
            if PROVISION {
                // A request counts once its entire slice exists. Earlier
                // publication would let rejected growth pin this slot. A
                // callback can inspect release() or unwind, so publish first.
                let provision = &self.provisions[idx];
                provision.set(provision.get().max(n));
            }
            f(slice)
        } else {
            // All slots exhausted; allocate owned zeroed fallback.
            let mut owned = Vector::<T, P>::zeroed(n);
            f(owned.as_mut_slice())
        }
    }

    /// Like [`with_scratch`][Self::with_scratch] but provides uninitialized
    /// memory via a raw pointer. Growth reserves capacity without zeroing
    /// the newly exposed range.
    ///
    /// # Safety
    ///
    /// The callback must initialize every element before returning normally.
    /// Reads require an initialized element. The pointer is valid only
    /// during the callback.
    pub unsafe fn with_scratch_uninit<R>(&self, n: usize, f: impl FnOnce(*mut [T]) -> R) -> R {
        let depth = self.borrow_depth.get();
        if depth < MAX_POOL_SLOTS as u8 {
            let _guard = BorrowGuard::enter(&self.borrow_depth, depth);
            let idx = depth as usize;
            // SAFETY: borrow_depth tracking ensures exclusive access to this slot.
            let vec = unsafe { &mut *self.slots[idx].get() };
            if vec.capacity() < n {
                if vec.is_empty() {
                    vec.reallocate_uninit_discarding(n);
                } else {
                    vec.reserve_capacity(n);
                }
                self.slot_capacities[idx].set(vec.capacity());
            }
            let raw = core::ptr::slice_from_raw_parts_mut(vec.as_mut_ptr(), n);
            // Preserve the old initialized length if `f` unwinds so the next
            // safe borrow zeroes any newly exposed elements.
            let result = f(raw);
            // SAFETY: `f` returned normally, discharging the caller's contract
            // to initialize `[0, n)`; capacity >= n was established above.
            unsafe { vec.set_len_unchecked(n) };
            result
        } else {
            let mut owned = Vector::<T, P>::with_capacity(n);
            let raw = core::ptr::slice_from_raw_parts_mut(owned.as_mut_ptr(), n);
            f(raw)
        }
    }
}

#[cfg(feature = "eunomia")]
impl<P: Policy> Pool<u8, P> {
    /// Borrows a zeroed 64-byte-aligned byte scratch slot and exposes it as
    /// `&mut [T]` for any non-ZST `T: eunomia::Pod` whose alignment does not
    /// exceed [`DEFAULT_SCRATCH_ALIGN`](super::super::DEFAULT_SCRATCH_ALIGN).
    ///
    /// Lets generic kernels share a single thread-local `ScratchPool<u8>`
    /// without monomorphizing separate TLS pools per element type.
    ///
    /// # Panics
    ///
    /// Panics if `T` is zero-sized, requires alignment above
    /// `DEFAULT_SCRATCH_ALIGN`, or `count * size_of::<T>()` overflows `usize`.
    #[inline]
    pub fn with_scratch_as<T: eunomia::Pod, R>(
        &self,
        count: usize,
        f: impl FnOnce(&mut [T]) -> R,
    ) -> R {
        assert!(
            core::mem::size_of::<T>() > 0,
            "ScratchPool::with_scratch_as does not support zero-sized types"
        );
        assert!(
            core::mem::align_of::<T>() <= super::super::DEFAULT_SCRATCH_ALIGN,
            "ScratchPool::with_scratch_as alignment {} exceeds DEFAULT_SCRATCH_ALIGN",
            core::mem::align_of::<T>()
        );
        let Some(byte_len) = count.checked_mul(core::mem::size_of::<T>()) else {
            panic!("ScratchPool::with_scratch_as byte size overflow");
        };
        self.borrow_slot::<false, R>(byte_len, |bytes| {
            let typed: &mut [T] = eunomia::layout::cast_slice_mut(bytes);
            f(typed)
        })
    }
}

#[cfg(all(test, feature = "eunomia"))]
mod tests {
    use super::super::ScratchPool;

    #[test]
    fn with_scratch_as_provides_aligned_typed_zeroed_slices() {
        let pool = ScratchPool::<u8>::new();
        let sum = pool.with_scratch_as::<f32, f32>(16, |slice| {
            assert_eq!(slice.len(), 16);
            assert_eq!(slice.as_ptr().addr() % 64, 0);
            assert!(slice.iter().all(|&v| v == 0.0));
            slice[0] = 2.5;
            slice[15] = 7.5;
            slice.iter().sum()
        });
        assert_eq!(sum, 10.0);
    }
}
