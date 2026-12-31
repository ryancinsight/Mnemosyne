//! Opt-in process-wide (cross-thread) allocation counting for parallel test harnesses.
//!
//! Outside an open [`measure_process`] window, recording performs a single
//! `Relaxed` atomic load and branch with no stores or read-modify-write ops.

use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicUsize, Ordering};

use super::AllocationDelta;

#[cfg_attr(any(target_arch = "aarch64", target_arch = "x86_64"), repr(align(128)))]
#[cfg_attr(
    not(any(target_arch = "aarch64", target_arch = "x86_64")),
    repr(align(64))
)]
struct PaddedWindowGate(AtomicUsize);

#[cfg_attr(any(target_arch = "aarch64", target_arch = "x86_64"), repr(align(128)))]
#[cfg_attr(
    not(any(target_arch = "aarch64", target_arch = "x86_64")),
    repr(align(64))
)]
struct PaddedAllocCounters {
    allocations: AtomicUsize,
    bytes_allocated: AtomicUsize,
}

#[cfg_attr(any(target_arch = "aarch64", target_arch = "x86_64"), repr(align(128)))]
#[cfg_attr(
    not(any(target_arch = "aarch64", target_arch = "x86_64")),
    repr(align(64))
)]
struct PaddedDeallocCounters {
    deallocations: AtomicUsize,
    reallocations: AtomicUsize,
    bytes_deallocated: AtomicUsize,
}

static OPEN_WINDOWS: PaddedWindowGate = PaddedWindowGate(AtomicUsize::new(0));
static ALLOC: PaddedAllocCounters = PaddedAllocCounters {
    allocations: AtomicUsize::new(0),
    bytes_allocated: AtomicUsize::new(0),
};
static DEALLOC: PaddedDeallocCounters = PaddedDeallocCounters {
    deallocations: AtomicUsize::new(0),
    reallocations: AtomicUsize::new(0),
    bytes_deallocated: AtomicUsize::new(0),
};

#[inline]
fn snapshot() -> AllocationDelta {
    AllocationDelta {
        allocations: ALLOC.allocations.load(Ordering::Relaxed),
        deallocations: DEALLOC.deallocations.load(Ordering::Relaxed),
        reallocations: DEALLOC.reallocations.load(Ordering::Relaxed),
        bytes_allocated: ALLOC.bytes_allocated.load(Ordering::Relaxed),
        bytes_deallocated: DEALLOC.bytes_deallocated.load(Ordering::Relaxed),
    }
}

#[inline]
fn record_alloc(size: usize) {
    if OPEN_WINDOWS.0.load(Ordering::Relaxed) == 0 {
        return;
    }
    ALLOC.allocations.fetch_add(1, Ordering::Relaxed);
    ALLOC.bytes_allocated.fetch_add(size, Ordering::Relaxed);
}

#[inline]
fn record_dealloc(size: usize) {
    if OPEN_WINDOWS.0.load(Ordering::Relaxed) == 0 {
        return;
    }
    DEALLOC.deallocations.fetch_add(1, Ordering::Relaxed);
    DEALLOC.bytes_deallocated.fetch_add(size, Ordering::Relaxed);
}

#[inline]
fn record_realloc(old_size: usize, new_size: usize) {
    if OPEN_WINDOWS.0.load(Ordering::Relaxed) == 0 {
        return;
    }
    DEALLOC.reallocations.fetch_add(1, Ordering::Relaxed);
    if new_size >= old_size {
        ALLOC
            .bytes_allocated
            .fetch_add(new_size - old_size, Ordering::Relaxed);
    } else {
        DEALLOC
            .bytes_deallocated
            .fetch_add(old_size - new_size, Ordering::Relaxed);
    }
}

struct OpenProcessWindow;

impl OpenProcessWindow {
    #[inline]
    fn enter() -> Self {
        OPEN_WINDOWS.0.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for OpenProcessWindow {
    #[inline]
    fn drop(&mut self) {
        OPEN_WINDOWS.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A [`GlobalAlloc`] that forwards verbatim to `A` and counts successful
/// allocator traffic across all threads while a [`measure_process`] window is
/// open.
///
/// Outside any open window, each allocator call performs one `Relaxed` load
/// and branch with no atomic stores. Composes cleanly with
/// [`super::CountingAllocator`] when a single test binary needs both
/// per-thread and cross-thread windows.
#[repr(transparent)]
#[derive(Debug, Default)]
pub struct ProcessCountingAllocator<A>(A);

impl<A> ProcessCountingAllocator<A> {
    /// Wraps `inner`. `const`, so the wrapper can initialize a `static`.
    #[must_use]
    pub const fn new(inner: A) -> Self {
        Self(inner)
    }
}

// SAFETY: every method forwards to `A` with unchanged arguments and return
// values. Recording uses only lock-free `Relaxed` atomic counters and never
// allocates or panics.
unsafe impl<A: GlobalAlloc> GlobalAlloc for ProcessCountingAllocator<A> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `alloc`'s contract for `layout`.
        let ptr = unsafe { self.0.alloc(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds `dealloc`'s contract for `ptr` and `layout`.
        unsafe { self.0.dealloc(ptr, layout) };
        record_dealloc(layout.size());
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `alloc_zeroed`'s contract for `layout`.
        let ptr = unsafe { self.0.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller upholds `realloc`'s contract.
        let new_ptr = unsafe { self.0.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_realloc(layout.size(), new_size);
        }
        new_ptr
    }
}

/// Runs `body` and returns its value alongside the cross-thread allocator
/// delta observed through any installed [`ProcessCountingAllocator`].
///
/// Nested windows compose cleanly, and panicking bodies close their window on
/// unwind.
pub fn measure_process<R>(body: impl FnOnce() -> R) -> (R, AllocationDelta) {
    let _window = OpenProcessWindow::enter();
    let before = snapshot();
    let value = body();
    let after = snapshot();
    (value, after.since(&before))
}

#[cfg(test)]
mod tests {
    use super::{OPEN_WINDOWS, Ordering, measure_process, record_alloc, snapshot};

    #[test]
    fn recording_is_inert_when_closed_and_restores_on_unwind() {
        let before = snapshot();
        record_alloc(32);
        assert_eq!(snapshot(), before);

        let ((), delta) = measure_process(|| {
            record_alloc(32);
            std::thread::scope(|scope| {
                scope.spawn(|| record_alloc(16));
            });
        });
        assert!(delta.allocations >= 2);
        assert!(delta.bytes_allocated >= 48);

        let panic = std::panic::catch_unwind(|| {
            let _ = measure_process(|| -> () { panic!("process-window unwind") });
        });
        assert!(panic.is_err());
        assert_eq!(OPEN_WINDOWS.0.load(Ordering::Acquire), 0);

        let after_unwind = snapshot();
        record_alloc(64);
        assert_eq!(snapshot(), after_unwind);
    }
}
