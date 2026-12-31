//! [`RawHeap`]'s shared struct shape, its `Send`/`Default` impls, and the
//! public `new`/`alloc`/`stats` entry points the concern submodules extend
//! through additional `impl` blocks.

use core::alloc::Layout;
use mnemosyne_core::AllocPolicy;
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::{HasSegmentPool, ThreadAllocator};

pub(super) struct AllocatingGuard<'a>(&'a core::cell::Cell<bool>);

impl<'a> AllocatingGuard<'a> {
    #[inline(always)]
    pub(super) fn enter(gate: &'a core::cell::Cell<bool>) -> Self {
        gate.set(true);
        Self(gate)
    }
}

impl Drop for AllocatingGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.0.set(false);
    }
}

pub(crate) struct RawHeap<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> {
    pub(super) allocator: core::cell::UnsafeCell<ThreadAllocator<B>>,
    /// Re-entrancy gate for `allocator`, a sibling rather than a field inside
    /// it: the gate decides whether forming `&mut ThreadAllocator` is legal, so
    /// it cannot live in the memory that borrow covers. Same reasoning as
    /// `LocalAllocatorSlot::is_allocating`.
    pub(super) is_allocating: core::cell::Cell<bool>,
    _policy: core::marker::PhantomData<P>,
}

// SAFETY: `RawHeap<P, B>` holds an `UnsafeCell<ThreadAllocator<B>>` accessed
// exclusively through `&self` methods with no internal synchronization.
// Exclusive cross-thread transfer (`Send`, without `Sync`) is sound because
// `RawHeap` never dereferences `Segment::owner_allocator` or calls
// `resolve_owner_slot`, and releases/orphans owned segments on `Drop`.
// Both `thread_local_scope` and `sync_scope` preserve exclusive ownership.
unsafe impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> Send for RawHeap<P, B> {}

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> Default for RawHeap<P, B> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> RawHeap<P, B> {
    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            allocator: core::cell::UnsafeCell::new(ThreadAllocator::new()),
            is_allocating: core::cell::Cell::new(false),
            _policy: core::marker::PhantomData,
        }
    }

    #[inline(always)]
    pub(crate) fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `alloc_inner` only requires that no other borrow of the
        // `UnsafeCell<ThreadAllocator>` is live across the call; this `&self`
        // method holds no such borrow, and thread-confinement (see the
        // `unsafe impl Send`) guarantees no concurrent accessor on another
        // thread.
        let ptr = unsafe { self.alloc_inner(layout) };
        if !ptr.is_null() {
            mnemosyne_prof::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(layout.size()));
        }
        ptr
    }

    #[cfg(test)]
    #[inline(always)]
    pub(crate) fn stats(&self) -> mnemosyne_local::ThreadAllocatorStats {
        // SAFETY: forms a shared `&ThreadAllocator` to read immutable
        // statistics. No `&mut` borrow of the `UnsafeCell` is live in this
        // test-only accessor, and thread-confinement precludes a concurrent
        // mutator, so the shared reference does not alias a live exclusive one.
        unsafe { (&*self.allocator.get()).stats() }
    }

    #[cfg(test)]
    pub(crate) fn with_reentrant_gate<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = AllocatingGuard::enter(&self.is_allocating);
        f()
    }
}
