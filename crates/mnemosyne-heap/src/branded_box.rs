use crate::Heap;
use crate::brand::{BrandedBlock, BrandedCell};
use crate::heap::BlockFreeGuard;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;
use melinoe::ReadPermit;
use mnemosyne_core::AllocPolicy;
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::HasSegmentPool;

/// A uniquely owned, safe pointer to heap-allocated memory of type `T` from a `Heap`.
///
/// Automatically drops `T` and deallocates the memory back to the heap on drop.
pub struct BrandedBox<
    'brand,
    'heap,
    T: ?Sized,
    P: AllocPolicy = mnemosyne_core::StandardPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B> = mnemosyne_backend::MemoryBackendWrapper,
> {
    pub(crate) ptr: NonNull<T>,
    pub(crate) heap: &'heap Heap<'brand, P, B>,
    pub(crate) _non_send_sync: core::marker::PhantomData<*mut ()>,
}

impl<'brand, 'heap, T, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>>
    BrandedBox<'brand, 'heap, T, P, B>
{
    /// Creates a new `BrandedBox` containing `val` allocated from the given `Heap`.
    #[inline(always)]
    pub fn new<Permit>(heap: &'heap Heap<'brand, P, B>, permit: Permit, val: T) -> Option<Self>
    where
        Permit: ReadPermit<'brand>,
    {
        if core::mem::size_of::<T>() == 0 {
            let ptr: NonNull<T> = NonNull::dangling();
            // SAFETY: `T` is zero-sized, so `NonNull::dangling()` is a valid,
            // aligned pointer for a zero-byte write. `write` moves `val` into the
            // (zero-sized) location, conceptually transferring ownership to the
            // box; no storage is allocated, read, or aliased.
            unsafe {
                ptr.as_ptr().write(val);
            }
            return Some(Self {
                ptr,
                heap,
                _non_send_sync: core::marker::PhantomData,
            });
        }

        let block = heap.alloc_init(permit, val)?;
        Some(Self {
            ptr: block.ptr,
            heap,
            _non_send_sync: core::marker::PhantomData,
        })
    }
}

impl<'brand, 'heap, T: ?Sized, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>>
    BrandedBox<'brand, 'heap, T, P, B>
{
    /// Consumes the `BrandedBox`, returning the wrapped raw block without dropping or deallocating.
    #[inline(always)]
    pub fn into_raw(self) -> BrandedBlock<'brand, T> {
        let block = BrandedBlock {
            ptr: self.ptr,
            _marker: PhantomData,
        };
        core::mem::forget(self);
        block
    }

    /// Converts this `BrandedBox` into a shared `BrandedCell`.
    ///
    /// The memory remains allocated until it is manually reclaimed.
    #[inline(always)]
    pub fn into_cell(self) -> BrandedCell<'brand, T> {
        let block = self.into_raw();
        // SAFETY: `from_block` requires the block to be initialized with a valid
        // `T`. `self` is a live `BrandedBox`, whose invariant is that `self.ptr`
        // points to an initialized `T`; `into_raw` transfers that block out
        // without dropping or freeing, so the initialized-value invariant carries
        // over unchanged.
        unsafe { BrandedCell::from_block(block) }
    }

    /// Reconstructs a `BrandedBox` from a shared `BrandedCell`.
    ///
    /// # Safety
    /// The caller must ensure that no other copies of this `BrandedCell` (or pointers derived from it)
    /// are active or will be used.
    #[inline(always)]
    pub unsafe fn from_cell(heap: &'heap Heap<'brand, P, B>, cell: BrandedCell<'brand, T>) -> Self {
        // SAFETY: a `BrandedCell` wraps a block holding an initialized `T`, and
        // this function's contract makes `cell` the only live handle to it — so
        // the block `into_block` yields carries a valid `T` and a single owner,
        // which is `from_raw`'s requirement. The shared `'brand` proves the block
        // came from `heap`.
        unsafe { Self::from_raw(heap, cell.into_block()) }
    }

    /// Reconstructs a `BrandedBox` from a raw block.
    ///
    /// # Safety
    /// The memory block must be initialized with a valid value of type `T`.
    #[inline(always)]
    pub unsafe fn from_raw(
        heap: &'heap Heap<'brand, P, B>,
        block: BrandedBlock<'brand, T>,
    ) -> Self {
        Self {
            ptr: block.ptr,
            heap,
            _non_send_sync: core::marker::PhantomData,
        }
    }
}

impl<'brand, 'heap, T: ?Sized, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> Deref
    for BrandedBox<'brand, 'heap, T, P, B>
{
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        // SAFETY: the `BrandedBox` invariant guarantees `self.ptr` points to an
        // initialized, live, aligned `T` owned by this box. `&self` ties the
        // returned reference's lifetime to the borrow, and `BrandedBox` is
        // `!Send`/`!Sync`, so no aliasing mutable access can occur concurrently.
        unsafe { self.ptr.as_ref() }
    }
}

impl<'brand, 'heap, T: ?Sized, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>>
    DerefMut for BrandedBox<'brand, 'heap, T, P, B>
{
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: the `BrandedBox` invariant guarantees `self.ptr` points to an
        // initialized, live, aligned `T` uniquely owned by this box. `&mut self`
        // proves exclusive access, so the returned unique reference cannot alias
        // any other reference for its lifetime.
        unsafe { self.ptr.as_mut() }
    }
}

impl<'brand, 'heap, T: ?Sized, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> Drop
    for BrandedBox<'brand, 'heap, T, P, B>
{
    #[inline]
    fn drop(&mut self) {
        // SAFETY: the `BrandedBox` invariant guarantees `self.ptr` points to an
        // initialized, live `T` (possibly unsized) uniquely owned by this box.
        // `as_ref` reads the metadata to compute the value's size;
        // `drop_in_place` runs the value's destructor exactly once (drop is
        // invoked at most once per box). Only non-ZST values hold a block —
        // a ZST's pointer is the dangling sentinel and was never allocated — so
        // only that branch arms the guard, which owns the block for the
        // destructor's duration and returns it to `self.heap` exactly once. The
        // guard rather than a trailing call is what keeps the block from leaking
        // when `T::drop` panics and unwinds out of `drop_in_place`.
        unsafe {
            if core::mem::size_of_val(self.ptr.as_ref()) == 0 {
                core::ptr::drop_in_place(self.ptr.as_ptr());
            } else {
                let _free = BlockFreeGuard::new(self.heap, self.ptr.as_ptr().cast::<u8>());
                core::ptr::drop_in_place(self.ptr.as_ptr());
            }
        }
    }
}

impl<'brand, 'heap, T: Clone, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>>
    BrandedBox<'brand, 'heap, T, P, B>
{
    /// Clones the box using the given allocator read permit.
    ///
    /// Returns `None` if allocation fails.
    #[inline]
    pub fn clone_in<Permit>(&self, permit: &Permit) -> Option<Self>
    where
        for<'token> &'token Permit: ReadPermit<'brand>,
    {
        Self::new(self.heap, permit, (**self).clone())
    }
}

impl<
    'brand,
    'heap,
    T: ?Sized + core::fmt::Debug,
    P: AllocPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
> core::fmt::Debug for BrandedBox<'brand, 'heap, T, P, B>
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&**self, f)
    }
}

impl<
    'brand,
    'heap,
    T: ?Sized + core::fmt::Display,
    P: AllocPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
> core::fmt::Display for BrandedBox<'brand, 'heap, T, P, B>
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&**self, f)
    }
}

impl<'brand, 'heap, T: ?Sized, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>>
    core::fmt::Pointer for BrandedBox<'brand, 'heap, T, P, B>
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Pointer::fmt(&self.ptr.as_ptr(), f)
    }
}

impl<
    'brand,
    'heap,
    T: ?Sized + PartialEq,
    P: AllocPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
> PartialEq for BrandedBox<'brand, 'heap, T, P, B>
{
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}
impl<'brand, 'heap, T: ?Sized + Eq, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>>
    Eq for BrandedBox<'brand, 'heap, T, P, B>
{
}

impl<
    'brand,
    'heap,
    T: ?Sized + PartialOrd,
    P: AllocPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
> PartialOrd for BrandedBox<'brand, 'heap, T, P, B>
{
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        (**self).partial_cmp(&**other)
    }
}
impl<'brand, 'heap, T: ?Sized + Ord, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>>
    Ord for BrandedBox<'brand, 'heap, T, P, B>
{
    #[inline]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        (**self).cmp(&**other)
    }
}
impl<
    'brand,
    'heap,
    T: ?Sized + core::hash::Hash,
    P: AllocPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
> core::hash::Hash for BrandedBox<'brand, 'heap, T, P, B>
{
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        (**self).hash(state);
    }
}
