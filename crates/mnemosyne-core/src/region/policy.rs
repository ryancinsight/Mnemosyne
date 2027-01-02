//! Compile-time ownership. Only the process policy can transfer storage to Vec.
use core::alloc::{GlobalAlloc, Layout};
mod sealed {
    pub trait Sealed {}
}

/// Const construction of empty thread-local owners.
///
/// # Safety
/// The allocator must keep its allocations valid when moved, including
/// across threads if Send. No allocation can point inside the handle.
/// Cloning a handle must preserve these guarantees.
pub unsafe trait ConstAllocator: GlobalAlloc + Sized {
    /// Initial allocator value, moved into each owner.
    const INITIAL: Self;
}

/// Sealed allocation strategies.
pub trait Policy: Storage {
    /// Const construction for thread-local pools.
    const INITIAL: Self;
}

/// Provider operations for policies that retain runtime state.
pub trait Storage: sealed::Sealed + Sized {
    /// True only for the allocator used by Vec.
    const PROCESS: bool;
    /// # Safety
    /// Layout must have positive size.
    unsafe fn allocate<const ZEROED: bool>(&self, layout: Layout) -> *mut u8;
    /// # Safety
    /// Supply a live, unique allocation and its exact layout. The new size
    /// must be positive and valid with unchanged alignment.
    unsafe fn resize(&self, base: *mut u8, old: Layout, size: usize) -> *mut u8;
    /// # Safety
    /// Release a live, unborrowed allocation with its exact layout once.
    unsafe fn release(&self, base: *mut u8, layout: Layout);
}

/// Standalone Arena uses the process allocator.
#[derive(Clone, Copy)]
pub struct Process;
impl sealed::Sealed for Process {}
impl Policy for Process {
    const INITIAL: Self = Self;
}
impl Storage for Process {
    const PROCESS: bool = true;
    #[inline]
    unsafe fn allocate<const ZEROED: bool>(&self, layout: Layout) -> *mut u8 {
        // SAFETY: caller supplies a nonempty layout.
        unsafe {
            if ZEROED {
                alloc::alloc::alloc_zeroed(layout)
            } else {
                alloc::alloc::alloc(layout)
            }
        }
    }
    #[inline]
    unsafe fn resize(&self, base: *mut u8, old: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller preserves the process allocation and alignment.
        unsafe { alloc::alloc::realloc(base, old, size) }
    }
    #[inline]
    unsafe fn release(&self, base: *mut u8, layout: Layout) {
        // SAFETY: caller passes the original allocation and layout.
        unsafe { alloc::alloc::dealloc(base, layout) }
    }
}

/// Retains the concrete allocator, including through remote release.
#[derive(Clone)]
pub struct Bound<A>(A);
impl<A: GlobalAlloc> Bound<A> {
    /// Move this exact allocator into the policy.
    ///
    /// # Safety
    /// Moving the handle must never invalidate its allocations, including
    /// across threads if Send. The same applies to any clones. In particular,
    /// an allocator with storage embedded in the handle is unsuitable.
    #[inline]
    pub const unsafe fn new(allocator: A) -> Self {
        Self(allocator)
    }
}
impl<A: GlobalAlloc> sealed::Sealed for Bound<A> {}
impl<A: ConstAllocator> Policy for Bound<A> {
    const INITIAL: Self = Self(A::INITIAL);
}
impl<A: GlobalAlloc> Storage for Bound<A> {
    const PROCESS: bool = false;
    #[inline]
    unsafe fn allocate<const ZEROED: bool>(&self, layout: Layout) -> *mut u8 {
        // SAFETY: caller supplies a nonempty layout.
        unsafe {
            if ZEROED {
                self.0.alloc_zeroed(layout)
            } else {
                self.0.alloc(layout)
            }
        }
    }
    #[inline]
    unsafe fn resize(&self, base: *mut u8, old: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller preserves the provider allocation and alignment.
        unsafe { self.0.realloc(base, old, size) }
    }
    #[inline]
    unsafe fn release(&self, base: *mut u8, layout: Layout) {
        // SAFETY: caller passes the original allocation and layout.
        unsafe { self.0.dealloc(base, layout) }
    }
}
