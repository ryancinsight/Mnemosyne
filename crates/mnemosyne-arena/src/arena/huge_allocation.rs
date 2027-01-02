//! Safe RAII handle for large/huge arena allocations with explicit NUMA affinity.

use super::{allocate_large_or_huge_inner, deallocate_large_or_huge};
use crate::segment::HasSegmentPool;
use core::marker::PhantomData;
use core::mem::{ManuallyDrop, MaybeUninit};
use core::ptr::NonNull;
use core::slice;
use mnemosyne_core::types::Segment;
use themis::NumaNodeId;

/// Owned RAII handle for a large/huge allocation produced by
/// [`allocate_large_or_huge_on_node`].
///
/// Encapsulates the payload pointer, owning [`Segment`] metadata pointer,
/// requested size, alignment, NUMA node affinity, and freshness flag so callers
/// never need to read raw back-pointers from `ptr - size_of::<*mut Segment>()`.
/// Dropping releases the allocation back through [`deallocate_large_or_huge`]
/// for backend `B`.
#[derive(Debug)]
pub struct HugeAllocation<B: HasSegmentPool> {
    ptr: NonNull<u8>,
    segment: NonNull<Segment>,
    len: usize,
    align: usize,
    numa_node: NumaNodeId,
    fresh: bool,
    _backend: PhantomData<fn() -> B>,
}

// SAFETY: `HugeAllocation<B>` uniquely owns the mapped payload `[ptr, ptr + len)`
// and its associated segment slot; transferring it to another thread transfers
// sole ownership, matching `Box<[MaybeUninit<u8>]>`. `B` is a static backend
// marker held via `PhantomData<fn() -> B>`.
unsafe impl<B: HasSegmentPool> Send for HugeAllocation<B> {}

// SAFETY: Shared references (`&HugeAllocation<B>`) only expose immutable views
// over the uniquely owned allocation bytes and read-only metadata fields, matching
// `Box<[MaybeUninit<u8>]>`.
unsafe impl<B: HasSegmentPool> Sync for HugeAllocation<B> {}

impl<B: HasSegmentPool> HugeAllocation<B> {
    /// Returns the non-null payload pointer.
    #[must_use]
    #[inline]
    pub const fn as_non_null(&self) -> NonNull<u8> {
        self.ptr
    }

    /// Returns the raw mutable payload pointer.
    #[must_use]
    #[inline]
    pub const fn as_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    /// Returns the owning [`Segment`] metadata pointer recorded during allocation.
    #[must_use]
    #[inline]
    pub const fn segment_ptr(&self) -> *mut Segment {
        self.segment.as_ptr()
    }

    /// Returns the requested payload length in bytes.
    #[must_use]
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if [`Self::len`] is zero (always `false` for valid allocations).
    #[must_use]
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the requested payload alignment in bytes.
    #[must_use]
    #[inline]
    pub const fn align(&self) -> usize {
        self.align
    }

    /// Returns the NUMA node associated with this allocation's owning segment.
    #[must_use]
    #[inline]
    pub const fn numa_node(&self) -> NumaNodeId {
        self.numa_node
    }

    /// Returns `true` when this allocation came from a fresh OS mapping rather
    /// than a cached huge-pool segment.
    #[must_use]
    #[inline]
    pub const fn is_fresh(&self) -> bool {
        self.fresh
    }

    /// Views the payload as an immutable slice of possibly uninitialized bytes.
    #[must_use]
    #[inline]
    pub fn as_uninit_slice(&self) -> &[MaybeUninit<u8>] {
        // SAFETY: `self.ptr` uniquely owns at least `self.len` live bytes valid
        // for `MaybeUninit<u8>` reads for the lifetime of `&self`.
        unsafe { slice::from_raw_parts(self.ptr.as_ptr().cast::<MaybeUninit<u8>>(), self.len) }
    }

    /// Views the payload as a mutable slice of possibly uninitialized bytes.
    #[must_use]
    #[inline]
    pub fn as_uninit_slice_mut(&mut self) -> &mut [MaybeUninit<u8>] {
        // SAFETY: `self.ptr` uniquely owns at least `self.len` live bytes valid
        // for `MaybeUninit<u8>` reads and writes for the lifetime of `&mut self`.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr().cast::<MaybeUninit<u8>>(), self.len) }
    }

    /// Zero-initializes the entire payload and returns it as an initialized
    /// mutable byte slice.
    #[must_use]
    #[inline]
    pub fn zero_fill(&mut self) -> &mut [u8] {
        // SAFETY: `self.ptr` uniquely owns at least `self.len` live, writable
        // bytes; writing zeroes initializes every byte before forming `&mut [u8]`.
        unsafe {
            core::ptr::write_bytes(self.ptr.as_ptr(), 0, self.len);
            slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len)
        }
    }

    /// Explicitly releases the allocation back to backend `B`, returning whether
    /// releasing (or caching into the huge pool) succeeded.
    #[must_use = "ignoring the release result drops the backend failure signal; bind it to `_released` when no recovery is possible"]
    #[inline]
    pub fn release(self) -> bool {
        let this = ManuallyDrop::new(self);
        // SAFETY: `this.ptr` and `this.segment` originated from
        // `allocate_large_or_huge_inner::<B>`, and `ManuallyDrop` suppresses
        // `Drop` so release happens exactly once.
        unsafe { deallocate_large_or_huge::<B>(this.ptr.as_ptr(), this.segment.as_ptr()) }
    }
}

impl<B: HasSegmentPool> Drop for HugeAllocation<B> {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.segment` originated from
        // `allocate_large_or_huge_inner::<B>` and have not been released yet.
        let _released =
            unsafe { deallocate_large_or_huge::<B>(self.ptr.as_ptr(), self.segment.as_ptr()) };
    }
}

/// Safely allocates a large/huge block of `size` bytes aligned to `align`,
/// honoring an explicit `numa_node` when `Some(node)` is supplied.
///
/// When `numa_node` is `Some(node)`:
/// - Cached huge-pool reuse is restricted strictly to segments belonging to
///   `node` (no cross-node stealing).
/// - Fresh mappings are bound to `node` via `bind_segment_to_numa_node` before
///   huge-page advice and segment-header initialization.
///
/// When `numa_node` is `None`, behavior matches
/// [`super::allocate_large_or_huge_with_freshness`] (local node first, then
/// stealing from non-empty remote nodes).
///
/// Returns `None` for invalid requests (`size == 0`, `size > MAX_ALLOC_SIZE`,
/// non-power-of-two `align`, or `align > SEGMENT_SIZE`), overflow, or backend
/// allocation failure.
#[must_use]
pub fn allocate_large_or_huge_on_node<B: HasSegmentPool>(
    size: usize,
    align: usize,
    numa_node: Option<NumaNodeId>,
    decommit_slack: bool,
) -> Option<HugeAllocation<B>> {
    let (ptr, segment, actual_node, fresh) =
        allocate_large_or_huge_inner::<B>(size, align, numa_node, decommit_slack)?;
    Some(HugeAllocation {
        ptr,
        segment,
        len: size,
        align,
        numa_node: actual_node,
        fresh,
        _backend: PhantomData,
    })
}
