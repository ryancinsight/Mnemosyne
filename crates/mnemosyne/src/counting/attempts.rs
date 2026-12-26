//! Request budgets are independent of successful heap traffic.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::Cell;

/// Requests made by one thread, including failures. A deallocation contributes
/// nothing. Requested bytes do not measure retained or peak memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct AllocationAttempts {
    /// Calls to `alloc`.
    pub alloc: usize,
    /// Calls to `alloc_zeroed`.
    pub alloc_zeroed: usize,
    /// Calls to `realloc`, including shrink and same-size requests.
    pub realloc: usize,
    /// Sum of allocation sizes and full realloc target sizes.
    pub requested_bytes: usize,
}

super::with_setters!(AllocationAttempts {
    alloc => with_alloc,
    alloc_zeroed => with_alloc_zeroed,
    realloc => with_realloc,
    requested_bytes => with_requested_bytes,
});

impl AllocationAttempts {
    /// Total attempted operations. Saturates for manually constructed values.
    /// Every valid request costs at least one byte, so a reported window's
    /// operation count always fits when its byte count fits.
    #[must_use]
    pub const fn operations(self) -> usize {
        self.alloc
            .saturating_add(self.alloc_zeroed)
            .saturating_add(self.realloc)
    }

    #[inline]
    fn plus(self, rhs: Self) -> State {
        let Some(requested_bytes) = self.requested_bytes.checked_add(rhs.requested_bytes) else {
            return State::Overflow;
        };
        // Each partial count is bounded by requested_bytes. Keep all math
        // non-panicking even in builds with overflow checks enabled.
        State::Open(Self {
            alloc: self.alloc.saturating_add(rhs.alloc),
            alloc_zeroed: self.alloc_zeroed.saturating_add(rhs.alloc_zeroed),
            realloc: self.realloc.saturating_add(rhs.realloc),
            requested_bytes,
        })
    }
}

#[derive(Clone, Copy)]
enum State {
    Closed,
    Open(AllocationAttempts),
    Overflow,
}

std::thread_local! {
    static CURRENT: Cell<State> = const { Cell::new(State::Closed) };
}

#[inline]
fn record(request: AllocationAttempts) {
    // As in the success counter, use const TLS with no destructor. A late
    // allocator call during thread teardown must never unwind.
    let _ = CURRENT.try_with(|slot| {
        if let State::Open(counts) = slot.get() {
            slot.set(counts.plus(request));
        }
    });
}

// Save the parent on the stack. Each child starts at zero, even if its parent
// overflowed. No nesting depth arithmetic or subtracting wrapped snapshots.
struct Window<'a> {
    slot: &'a Cell<State>,
    parent: State,
}

impl Drop for Window<'_> {
    #[inline]
    fn drop(&mut self) {
        self.slot.set(match (self.parent, self.slot.get()) {
            (State::Open(parent), State::Open(child)) => parent.plus(child),
            (State::Open(_), State::Overflow) => State::Overflow,
            (parent, _) => parent,
        });
    }
}

/// Run synchronous work and report attempts through any [`AttemptAllocator`]
/// on this thread. Without such a wrapper the result is empty. Nested scopes
/// count toward their parent exactly once, even when unwinding. Other threads
/// are excluded. Returns `None` for an overflowing byte sum, so it cannot be
/// mistaken for zero traffic. The closure's return value is always preserved.
///
/// ```
/// use mnemosyne::counting::{AttemptAllocator, measure_attempts};
/// use std::alloc::System;
///
/// #[global_allocator]
/// static HEAP: AttemptAllocator<System> = AttemptAllocator::new(System);
///
/// let mut buf = Vec::with_capacity(8);
/// let ((), requests) = measure_attempts(|| buf.push(1_u8));
/// assert_eq!(requests.unwrap().operations(), 0);
/// ```
pub fn measure_attempts<R>(body: impl FnOnce() -> R) -> (R, Option<AllocationAttempts>) {
    CURRENT.with(|slot| {
        let _window = Window {
            slot,
            parent: slot.replace(State::Open(AllocationAttempts::default())),
        };
        let value = body();
        let counts = match slot.get() {
            State::Open(counts) => Some(counts),
            State::Overflow | State::Closed => None,
        };
        (value, counts)
    })
}

/// Optional test wrapper for [`measure_attempts`]. Each request is counted
/// before forwarding, including null returns. Use one layer per allocator
/// chain. Wrap a [`super::CountingAllocator`] to also measure successes with
/// [`super::measure`]. Installing either wrapper alone leaves the other idle.
#[derive(Debug, Default)]
pub struct AttemptAllocator<A>(A);

impl<A> AttemptAllocator<A> {
    /// Wrap the selected allocator without changing its allocation policy.
    #[must_use]
    pub const fn new(inner: A) -> Self {
        Self(inner)
    }
}

// SAFETY: forward the original arguments and result exactly once. Recording
// uses only non-panicking arithmetic and const TLS, with no heap or locks.
unsafe impl<A: GlobalAlloc> GlobalAlloc for AttemptAllocator<A> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(AllocationAttempts {
            alloc: 1,
            requested_bytes: layout.size(),
            ..Default::default()
        });
        // SAFETY: the caller supplied a valid allocation layout.
        unsafe { self.0.alloc(layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(AllocationAttempts {
            alloc_zeroed: 1,
            requested_bytes: layout.size(),
            ..Default::default()
        });
        // SAFETY: forward the valid layout to the inner zeroing path.
        unsafe { self.0.alloc_zeroed(layout) }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(AllocationAttempts {
            realloc: 1,
            requested_bytes: size,
            ..Default::default()
        });
        // SAFETY: forward the live block, its layout and valid target unchanged.
        unsafe { self.0.realloc(ptr, layout, size) }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller supplies the live block and matching layout.
        unsafe { self.0.dealloc(ptr, layout) }
    }
}

#[cfg(test)]
mod tests {
    use super::{AllocationAttempts, CURRENT, State, measure_attempts, record};

    #[test]
    fn closed_gate_is_restored_after_unwind_and_success() {
        let check_closed = || {
            record(AllocationAttempts {
                alloc: 1,
                requested_bytes: 7,
                ..Default::default()
            });
            assert!(CURRENT.with(|slot| matches!(slot.get(), State::Closed)));
        };
        check_closed();
        let _ = measure_attempts(|| ());
        check_closed();
        let panic = std::panic::catch_unwind(|| measure_attempts(|| panic!("scope")));
        assert!(panic.is_err());
        check_closed();
    }
}
