//! The buffer itself: its layout, how it is created, and how it grows.
//!
//! The operations that change its length, the byte views over it, and the
//! traits it implements each live beside this. The growth helpers are
//! `pub(super)` so those siblings reach them through the parent.

use super::ScratchElement;
use core::marker::PhantomData;
use mnemosyne_core::region::policy::Policy;

/// Error returned by fallible [`super::AlignedVec`] allocation and reservation methods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignedAllocError {
    /// Requested element count overflows `usize` or exceeds `isize::MAX` bytes.
    CapacityOverflow,
    /// The underlying allocator returned null for `layout`.
    AllocFailure {
        /// Requested layout that could not be satisfied.
        layout: core::alloc::Layout,
    },
}

impl core::fmt::Display for AlignedAllocError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::CapacityOverflow => f.write_str("AlignedVec: capacity overflow"),
            Self::AllocFailure { layout } => write!(
                f,
                "AlignedVec: allocation failed (size={}, align={})",
                layout.size(),
                layout.align()
            ),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for AlignedAllocError {}

/// A growable buffer with guaranteed byte alignment for SIMD operations.
pub struct Vector<T: ScratchElement, P: Policy> {
    pub(super) base: *mut T,
    pub(super) policy: P,
    pub(super) len: usize,
    pub(super) capacity: usize,
    pub(super) _phantom: PhantomData<T>,
}

impl<P: Policy, T: ScratchElement> Vector<T, P> {
    pub(super) const ALLOCATION_ALIGNMENT: usize = {
        let natural = core::mem::align_of::<T>();
        if natural > T::ALIGN_BYTES {
            natural
        } else {
            T::ALIGN_BYTES
        }
    };

    /// Creates an aligned dangling sentinel with zero capacity.
    #[inline]
    pub const fn dangling() -> Self {
        Self {
            policy: P::INITIAL,
            base: core::ptr::without_provenance_mut(Self::ALLOCATION_ALIGNMENT),
            len: 0,
            capacity: 0,
            _phantom: PhantomData,
        }
    }

    /// Creates a new `AlignedVec` with the given initial capacity.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self::allocate::<false>(capacity)
    }

    /// Creates an `AlignedVec` of exactly `len` zero-initialized elements.
    ///
    /// Equivalent to `with_capacity(len)` followed by `ensure_len(len)`, but
    /// expressed as a single constructor. All elements are zero (valid per the
    /// [`ScratchElement`] invariant).
    #[inline]
    #[must_use]
    pub fn zeroed(len: usize) -> Self {
        Self::allocate::<true>(len)
    }

    /// A logical capacity c occupies c × size_of::<T>() bytes. At zero
    /// bytes the aligned dangling pointer remains valid for every empty
    /// access. No allocation exists to resize, transfer or release.
    #[inline]
    fn allocate<const ZEROED: bool>(capacity: usize) -> Self {
        Self::try_allocate::<ZEROED>(capacity).unwrap_or_else(allocation_failed)
    }

    #[inline]
    fn try_allocate<const ZEROED: bool>(capacity: usize) -> Result<Self, AlignedAllocError> {
        let mut buffer = Self::dangling();
        if let Some(layout) = Self::try_layout_for(capacity)? {
            // SAFETY: the layout has positive size. Zeroed storage is valid
            // for ScratchElement, otherwise the initialized prefix stays empty.
            let ptr = unsafe { buffer.policy.allocate::<ZEROED>(layout) };
            if ptr.is_null() {
                return Err(AlignedAllocError::AllocFailure { layout });
            }
            buffer.base = ptr.cast();
        }
        buffer.capacity = capacity;
        if ZEROED {
            buffer.len = capacity;
        }
        Ok(buffer)
    }

    #[inline]
    pub(super) fn payload(&self) -> *mut T {
        if P::PROCESS {
            return self.base;
        }
        // SAFETY: empty vectors store an aligned, non-null dangling address.
        // Allocation and resize check for failure before replacing it.
        let base = unsafe { core::ptr::NonNull::new_unchecked(self.base.cast()) };
        mnemosyne_core::region::backing::start(base, Self::ALLOCATION_ALIGNMENT).cast()
    }

    /// Fallible counterpart to [`with_capacity`](Self::with_capacity).
    ///
    /// Returns [`AlignedAllocError::CapacityOverflow`] if the layout exceeds
    /// `isize::MAX` bytes, or [`AlignedAllocError::AllocFailure`] if the
    /// allocator returns null.
    #[inline]
    pub fn try_with_capacity(capacity: usize) -> Result<Self, AlignedAllocError> {
        Self::try_allocate::<false>(capacity)
    }

    /// Allocate zero-initialized elements, reporting overflow or allocation failure.
    #[inline]
    pub fn try_zeroed(len: usize) -> Result<Self, AlignedAllocError> {
        Self::try_allocate::<true>(len)
    }

    /// Fallibly reserves capacity for at least `additional` more elements
    /// without initializing them or changing `len`.
    #[inline]
    pub fn try_reserve_exact(&mut self, additional: usize) -> Result<(), AlignedAllocError> {
        let needed = self
            .len
            .checked_add(additional)
            .ok_or(AlignedAllocError::CapacityOverflow)?;
        if needed <= self.capacity {
            return Ok(());
        }
        self.try_resize_capacity(needed)
    }

    /// Returns a mutable slice of the initialized elements.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        // SAFETY: the aligned pointer spans the initialized prefix, including
        // a zero-byte range for empty or zero-sized storage. Capacity covers
        // all `self.len` initialized elements (`with_capacity`
        // starts `len` at 0; `ensure_len` zero-initializes every newly exposed
        // element before advancing `len`). `T: ScratchElement` is `Copy`/POD, so
        // the initialized bytes form valid `T` values. `&mut self` proves
        // exclusive access for the slice's lifetime.
        unsafe { core::slice::from_raw_parts_mut(self.payload(), self.len) }
    }

    /// Returns a shared slice of the initialized elements.
    #[inline]
    pub fn as_slice(&self) -> &[T] {
        // SAFETY: same validity argument as `as_mut_slice` — `[0, self.len)` is
        // initialized POD `T`. `&self` precludes concurrent mutation for the
        // slice's lifetime.
        unsafe { core::slice::from_raw_parts(self.payload(), self.len) }
    }

    /// Number of initialized elements: the prefix `as_slice` exposes.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether no element is initialized (`len() == 0`).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Elements the current allocation can hold before `ensure_len` must
    /// reallocate; never less than `len()`.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Grows the allocation so `additional` more elements fit without another
    /// reallocation. Leaves `len` and the buffer contents alone.
    ///
    /// # Panics
    ///
    /// Panics with "capacity overflow" when `len + additional` exceeds
    /// `usize::MAX`, as `Vec::reserve` does. Saturating here would let a
    /// zero-sized `T`, whose layout never overflows, report success and then
    /// wrap `len` on the following write.
    #[inline]
    pub(super) fn reserve(&mut self, additional: usize) {
        let needed = self
            .len
            .checked_add(additional)
            .unwrap_or_else(|| capacity_overflow());
        self.reserve_capacity(needed);
    }

    /// Ensures a total capacity without initializing elements or changing length.
    #[inline]
    pub(in crate::scratch) fn reserve_capacity(&mut self, needed: usize) {
        if needed > self.capacity {
            self.grow_geometric(needed);
        }
    }

    /// Sets the initialized length without writing the newly exposed range.
    ///
    /// # Safety
    ///
    /// `new_len` must not exceed [`Self::capacity`], and every element in the
    /// newly exposed range must be initialized before a safe read observes it.
    #[inline]
    pub unsafe fn set_len_unchecked(&mut self, new_len: usize) {
        debug_assert!(
            new_len <= self.capacity,
            "set_len_unchecked: {new_len} > capacity {}",
            self.capacity
        );
        self.len = new_len;
    }

    /// Raw pointer to the start of the aligned allocation. Valid for
    /// `capacity()` elements, of which the first `len()` are initialized;
    /// writes past `len()` do not extend the initialized prefix.
    #[inline]
    pub fn as_mut_ptr(&mut self) -> *mut T {
        self.payload()
    }

    /// Returns a raw pointer to the start of the initialized slice.
    ///
    /// Equivalent to `self.as_slice().as_ptr()`. Safe to call on shared
    /// references; the pointer is valid for `len()` elements.
    #[inline]
    pub fn as_ptr(&self) -> *const T {
        self.payload()
    }

    /// Returns the pointer range `as_ptr()..as_ptr().add(len())` as a
    /// `core::ops::Range<*const T>`.
    ///
    /// Useful for bounds checks and FFI handoffs that expect a pointer pair
    /// rather than a fat pointer.
    #[inline]
    pub fn as_ptr_range(&self) -> core::ops::Range<*const T> {
        // SAFETY: `self.payload().add(self.len)` stays within (or one-past-end of)
        // the allocation — `capacity >= len`.
        let start = self.payload() as *const T;
        // SAFETY: same argument as `as_slice`.
        let end = unsafe { start.add(self.len) };
        start..end
    }

    /// Mutable counterpart of [`as_ptr_range`][Self::as_ptr_range].
    ///
    /// Returns `as_mut_ptr()..as_mut_ptr().add(len())`.
    #[inline]
    pub fn as_mut_ptr_range(&mut self) -> core::ops::Range<*mut T> {
        let start = self.payload();
        // SAFETY: `self.payload().add(self.len)` stays within the allocation.
        let end = unsafe { start.add(self.len) };
        start..end
    }

    #[cold]
    #[inline(never)]
    fn resize_capacity(&mut self, capacity: usize) {
        self.try_resize_capacity(capacity)
            .unwrap_or_else(allocation_failed)
    }

    fn try_resize_capacity(&mut self, capacity: usize) -> Result<(), AlignedAllocError> {
        if let (Some(old), Some(new)) = (
            Self::layout_for(self.capacity),
            Self::try_layout_for(capacity)?,
        ) {
            // SAFETY: old describes the live allocation. Both layouts have
            // positive size and the same alignment. Realloc retains the
            // smaller byte prefix, including every element kept below.
            if !P::PROCESS && old.align() != Self::ALLOCATION_ALIGNMENT {
                // A moved base may require a different offset. Keep the old
                // allocation live until the complete retained prefix is copied.
                let mut next = Self::try_with_capacity(capacity)?;
                let keep = self.len.min(capacity);
                // SAFETY: allocations are disjoint. Both cover the initialized prefix.
                unsafe { core::ptr::copy_nonoverlapping(self.payload(), next.payload(), keep) };
                next.len = keep;
                *self = next;
                return Ok(());
            }
            // SAFETY: old and new have identical alignment and positive sizes.
            let ptr = unsafe { self.policy.resize(self.base.cast(), old, new.size()) };
            if ptr.is_null() {
                return Err(AlignedAllocError::AllocFailure { layout: new });
            }
            self.base = ptr.cast();
        } else if core::mem::size_of::<T>() != 0 {
            // For nonzero-sized elements one capacity must be empty,
            // so there is no initialized prefix to preserve.
            *self = Self::try_with_capacity(capacity)?;
            return Ok(());
        }
        self.capacity = capacity;
        self.len = self.len.min(capacity);
        Ok(())
    }

    /// Replaces the backing buffer with a fresh uninitialized allocation of at
    /// least `needed` elements (doubling the current capacity when larger),
    /// discarding prior contents without copying them and resetting `len = 0`.
    ///
    /// Allocates before freeing so OOM leaves `self` valid.
    #[cold]
    #[inline(never)]
    pub(in crate::scratch) fn reallocate_uninit_discarding(&mut self, needed: usize) {
        let new_capacity = self.capacity.saturating_mul(2).max(needed);
        *self = Self::with_capacity(new_capacity);
    }

    /// Applies the shared geometric growth policy to a required capacity.
    ///
    /// A virgin allocation is exact because `capacity` is zero; an existing
    /// allocation doubles unless the request is larger. The policy keeps
    /// reallocation and copy traffic amortized, while [`Self::shrink_to`]
    /// and the scratch-pool release path bound idle retention separately.
    #[cold]
    #[inline(never)]
    pub(super) fn grow_geometric(&mut self, needed: usize) {
        self.resize_capacity(needed.max(self.capacity.saturating_mul(2)));
    }

    /// Reduces capacity to the requested element count when smaller,
    /// truncating the initialized prefix only when necessary.
    #[inline]
    pub fn shrink_to(&mut self, new_capacity: usize) {
        if new_capacity < self.capacity {
            self.resize_capacity(new_capacity);
        }
    }

    #[inline]
    pub(super) fn layout_for(capacity: usize) -> Option<core::alloc::Layout> {
        Self::try_layout_for(capacity).unwrap_or_else(allocation_failed)
    }

    fn try_layout_for(capacity: usize) -> Result<Option<core::alloc::Layout>, AlignedAllocError> {
        let size = capacity
            .checked_mul(size_of::<T>())
            .ok_or(AlignedAllocError::CapacityOverflow)?;
        if size == 0 {
            return Ok(None);
        }
        let requested = core::alloc::Layout::from_size_align(size, Self::ALLOCATION_ALIGNMENT)
            .map_err(|_| AlignedAllocError::CapacityOverflow)?;
        if P::PROCESS {
            Ok(Some(requested))
        } else {
            mnemosyne_core::region::backing::backing(requested)
                .map(Some)
                .ok_or(AlignedAllocError::CapacityOverflow)
        }
    }
}

#[cold]
fn allocation_failed<T>(error: AlignedAllocError) -> T {
    match error {
        AlignedAllocError::CapacityOverflow => capacity_overflow(),
        AlignedAllocError::AllocFailure { layout } => alloc::alloc::handle_alloc_error(layout),
    }
}

/// Cold panic shared by every `AlignedVec<T>` instantiation, so the
/// capacity-overflow path is not monomorphized per element type.
#[cold]
#[inline(never)]
#[track_caller]
pub(super) fn capacity_overflow() -> ! {
    panic!("AlignedVec: capacity overflow")
}

#[cfg(test)]
mod tests {
    use super::super::{AlignedAllocError, AlignedVec};

    #[test]
    fn fallible_constructors_and_reserve_exact() {
        assert_eq!(
            AlignedVec::<u64>::try_with_capacity(usize::MAX).err(),
            Some(AlignedAllocError::CapacityOverflow)
        );
        assert_eq!(
            AlignedVec::<u64>::try_zeroed(usize::MAX).err(),
            Some(AlignedAllocError::CapacityOverflow)
        );
        let mut v = AlignedVec::<u32>::try_with_capacity(0).expect("zero capacity");
        assert_eq!(v.capacity(), 0);
        v.try_reserve_exact(8).expect("reserve 8");
        assert!(v.capacity() >= 8);
        assert_eq!(
            v.try_reserve_exact(usize::MAX).err(),
            Some(AlignedAllocError::CapacityOverflow)
        );
        let z = AlignedVec::<u32>::try_zeroed(16).expect("zeroed 16");
        assert_eq!(z.len(), 16);
        assert!(z.as_slice().iter().all(|&x| x == 0));
    }
}
