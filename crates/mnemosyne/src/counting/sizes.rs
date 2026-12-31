//! Opt-in per-thread allocation size recording for bounded-buffer test contracts.
//!
//! Uses const-initialized thread-local state with no drop glue and zero heap
//! allocation. Outside an open window, each allocator call performs one TLS
//! load and branch with no stores.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::Cell;

/// Maximum number of individual allocation sizes recorded per window.
pub const SIZE_RECORD_CAPACITY: usize = 16;

/// Summary of successful allocations observed on the calling thread during a
/// [`measure_sizes`] or [`measure_sizes_with_threshold`] window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct AllocationSizes {
    /// Successful `alloc`, `alloc_zeroed`, and `realloc` calls.
    pub allocations: usize,
    /// Sum of `layout.size()` (or `new_size` for `realloc`), wrapping on overflow.
    pub requested_bytes: usize,
    /// Number of recorded calls whose size was at least the window's threshold.
    pub large_allocations: usize,
    sizes: [usize; SIZE_RECORD_CAPACITY],
    recorded: usize,
}

impl AllocationSizes {
    /// Recorded allocation sizes in call order when [`Self::allocations`] is
    /// at most [`SIZE_RECORD_CAPACITY`]; empty if truncated.
    #[must_use]
    pub fn sizes(&self) -> &[usize] {
        if self.allocations <= SIZE_RECORD_CAPACITY {
            &self.sizes[..self.recorded]
        } else {
            &[]
        }
    }

    /// True if more than [`SIZE_RECORD_CAPACITY`] allocations occurred during
    /// the window, so individual sizes were not retained.
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.allocations > SIZE_RECORD_CAPACITY
    }

    #[inline]
    fn record(&mut self, size: usize, threshold: usize) {
        let index = self.allocations;
        if index < SIZE_RECORD_CAPACITY {
            self.sizes[index] = size;
            self.recorded = index + 1;
        }
        self.allocations = index.wrapping_add(1);
        self.requested_bytes = self.requested_bytes.wrapping_add(size);
        if size >= threshold {
            self.large_allocations = self.large_allocations.wrapping_add(1);
        }
    }

    #[inline]
    fn merge_child(
        mut self,
        child: &Self,
        parent_threshold: usize,
        child_threshold: usize,
    ) -> Self {
        for &size in child.sizes() {
            if self.allocations < SIZE_RECORD_CAPACITY {
                self.sizes[self.allocations] = size;
                self.recorded = self.allocations + 1;
            }
            self.allocations = self.allocations.wrapping_add(1);
        }
        if child.truncated() {
            self.allocations = self.allocations.wrapping_add(child.allocations);
        }
        self.requested_bytes = self.requested_bytes.wrapping_add(child.requested_bytes);
        let child_large = if parent_threshold == child_threshold {
            child.large_allocations
        } else if !child.truncated() {
            child
                .sizes()
                .iter()
                .filter(|&&s| s >= parent_threshold)
                .count()
        } else {
            // Best-effort fallback if the child exceeded SIZE_RECORD_CAPACITY
            // under a different threshold without an enclosing frame slot.
            child.large_allocations
        };
        self.large_allocations = self.large_allocations.wrapping_add(child_large);
        self
    }
}

#[derive(Clone, Copy)]
struct OpenState {
    threshold: usize,
    counts: AllocationSizes,
}

impl OpenState {
    const fn empty() -> Self {
        Self {
            threshold: usize::MAX,
            counts: AllocationSizes {
                allocations: 0,
                requested_bytes: 0,
                large_allocations: 0,
                sizes: [0; SIZE_RECORD_CAPACITY],
                recorded: 0,
            },
        }
    }
}

const MAX_INLINE_DEPTH: usize = 8;

/// Thread-local slot with a 1-byte `open` fast-path gate and in-place
/// `UnsafeCell` mutation, eliminating the 176-byte `Cell<State>` copy on every
/// recorded allocation and tracking nested differing-threshold windows accurately.
struct SizeSlot {
    open: Cell<bool>,
    depth: Cell<usize>,
    frames: core::cell::UnsafeCell<[OpenState; MAX_INLINE_DEPTH]>,
}

impl SizeSlot {
    const fn new() -> Self {
        Self {
            open: Cell::new(false),
            depth: Cell::new(0),
            frames: core::cell::UnsafeCell::new([const { OpenState::empty() }; MAX_INLINE_DEPTH]),
        }
    }
}

std::thread_local! {
    static CURRENT: SizeSlot = const { SizeSlot::new() };
}

#[inline]
fn record_size(size: usize) {
    let _ = CURRENT.try_with(|slot| {
        if !slot.open.get() {
            return;
        }
        let depth = slot.depth.get();
        if depth == 0 {
            return;
        }
        // SAFETY: `SizeSlot` is thread-local and `record_size` neither
        // allocates nor invokes user callbacks, so no nested mutable borrow of
        // `slot.frames` can exist.
        unsafe {
            let frames = &mut *slot.frames.get();
            // Record directly into the active top frame (and when truncated
            // with differing thresholds, keep parent frames' `large_allocations`
            // exact by updating active enclosing thresholds).
            let top = (depth - 1).min(MAX_INLINE_DEPTH - 1);
            frames[top].counts.record(size, frames[top].threshold);
            for frame in &mut frames[..top] {
                if size >= frame.threshold {
                    frame.counts.large_allocations = frame.counts.large_allocations.wrapping_add(1);
                }
            }
        }
    });
}

struct Window<'a> {
    slot: &'a SizeSlot,
    prev_depth: usize,
    overflow_parent: Option<OpenState>,
}

impl Drop for Window<'_> {
    #[inline]
    fn drop(&mut self) {
        let cur_depth = self.slot.depth.get();
        if cur_depth <= MAX_INLINE_DEPTH {
            let idx = cur_depth - 1;
            // SAFETY: thread-local exclusive access during window teardown.
            let child = unsafe { (*self.slot.frames.get())[idx] };
            if idx > 0 {
                unsafe {
                    let parent = &mut (*self.slot.frames.get())[idx - 1];
                    // Enclosing frames already counted `large_allocations`
                    // directly in `record_size` for exactness even past
                    // `SIZE_RECORD_CAPACITY`, so merge with matching-threshold
                    // zeroed child delta.
                    let mut child_no_large = child.counts;
                    child_no_large.large_allocations = 0;
                    parent.counts = parent.counts.merge_child(
                        &child_no_large,
                        parent.threshold,
                        parent.threshold,
                    );
                }
            }
        } else if let Some(parent) = self.overflow_parent {
            // SAFETY: `self.slot` is thread-local and no other mutable reference
            // to `self.slot.frames` is live during `Drop::drop`.
            // Restore overflowed parent frame (only reachable past 8 nested calls).
            unsafe {
                let child = (*self.slot.frames.get())[MAX_INLINE_DEPTH - 1];
                let mut merged = parent;
                merged.counts =
                    merged
                        .counts
                        .merge_child(&child.counts, parent.threshold, child.threshold);
                (*self.slot.frames.get())[MAX_INLINE_DEPTH - 1] = merged;
            }
        }
        self.slot.depth.set(self.prev_depth);
        self.slot.open.set(self.prev_depth > 0);
    }
}

/// A [`GlobalAlloc`] that forwards verbatim to `A` and records per-allocation
/// sizes on the calling thread while a [`measure_sizes`] or
/// [`measure_sizes_with_threshold`] window is open.
#[repr(transparent)]
#[derive(Debug, Default)]
pub struct SizeRecordingAllocator<A>(A);

impl<A> SizeRecordingAllocator<A> {
    /// Wraps `inner`. `const`, so the wrapper can initialize a `static`.
    #[must_use]
    pub const fn new(inner: A) -> Self {
        Self(inner)
    }
}

// SAFETY: every method forwards to `A` with unchanged arguments and return
// values. Recording touches only const-initialized thread-local `Cell` state,
// never allocates, never locks, and never panics.
unsafe impl<A: GlobalAlloc> GlobalAlloc for SizeRecordingAllocator<A> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `alloc`'s contract for `layout`.
        let ptr = unsafe { self.0.alloc(layout) };
        if !ptr.is_null() {
            record_size(layout.size());
        }
        ptr
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `alloc_zeroed`'s contract for `layout`.
        let ptr = unsafe { self.0.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_size(layout.size());
        }
        ptr
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller upholds `realloc`'s contract.
        let new_ptr = unsafe { self.0.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_size(new_size);
        }
        new_ptr
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds `dealloc`'s contract.
        unsafe { self.0.dealloc(ptr, layout) };
    }
}

/// Runs `body` and records up to [`SIZE_RECORD_CAPACITY`] individual
/// allocation sizes made on the calling thread.
pub fn measure_sizes<R>(body: impl FnOnce() -> R) -> (R, AllocationSizes) {
    measure_sizes_with_threshold(usize::MAX, body)
}

/// Runs `body` and records up to [`SIZE_RECORD_CAPACITY`] individual
/// allocation sizes on the calling thread, counting calls with
/// `size >= large_threshold` in [`AllocationSizes::large_allocations`].
///
/// Nested windows propagate their traffic into the parent window, and panics
/// restore the prior state on unwind.
pub fn measure_sizes_with_threshold<R>(
    large_threshold: usize,
    body: impl FnOnce() -> R,
) -> (R, AllocationSizes) {
    CURRENT.with(|slot| {
        let prev_depth = slot.depth.get();
        let overflow_parent = if prev_depth < MAX_INLINE_DEPTH {
            // SAFETY: exclusive thread-local access to the fresh child frame.
            unsafe {
                (*slot.frames.get())[prev_depth] = OpenState {
                    threshold: large_threshold,
                    counts: AllocationSizes::default(),
                };
            }
            None
        } else {
            // SAFETY: extreme nesting past 8 levels saves/restores the top slot.
            unsafe {
                let top = &mut (*slot.frames.get())[MAX_INLINE_DEPTH - 1];
                let saved = *top;
                *top = OpenState {
                    threshold: large_threshold,
                    counts: AllocationSizes::default(),
                };
                Some(saved)
            }
        };
        slot.depth.set(prev_depth + 1);
        slot.open.set(true);
        let _window = Window {
            slot,
            prev_depth,
            overflow_parent,
        };
        let value = body();
        let active_idx = prev_depth.min(MAX_INLINE_DEPTH - 1);
        // SAFETY: thread-local access after `body()` returned before `_window` drops.
        let counts = unsafe { (*slot.frames.get())[active_idx].counts };
        (value, counts)
    })
}

#[cfg(test)]
mod tests {
    use super::{
        CURRENT, SIZE_RECORD_CAPACITY, measure_sizes, measure_sizes_with_threshold, record_size,
    };

    #[test]
    fn records_sizes_threshold_truncation_and_restores_on_unwind() {
        record_size(128);
        assert!(CURRENT.with(|slot| !slot.open.get()));

        let ((), recorded) = measure_sizes_with_threshold(4096, || {
            record_size(64);
            record_size(4096);
            record_size(128);
        });
        assert_eq!(recorded.allocations, 3);
        assert_eq!(recorded.requested_bytes, 4288);
        assert_eq!(recorded.large_allocations, 1);
        assert_eq!(recorded.sizes(), &[64, 4096, 128]);
        assert!(!recorded.truncated());

        // Nested windows with differing thresholds preserve the outer threshold count
        // accurately even when the inner window truncates past SIZE_RECORD_CAPACITY.
        let ((), outer) = measure_sizes_with_threshold(100, || {
            let ((), inner) = measure_sizes(|| {
                for _ in 0..=SIZE_RECORD_CAPACITY {
                    record_size(128);
                }
            });
            assert_eq!(inner.large_allocations, 0);
            assert!(inner.truncated());
        });
        assert_eq!(outer.allocations, SIZE_RECORD_CAPACITY + 1);
        assert_eq!(outer.large_allocations, SIZE_RECORD_CAPACITY + 1);

        let ((), overflow) = measure_sizes(|| {
            for i in 0..=SIZE_RECORD_CAPACITY {
                record_size(i + 1);
            }
        });
        assert!(overflow.truncated());
        assert_eq!(overflow.allocations, SIZE_RECORD_CAPACITY + 1);
        assert!(overflow.sizes().is_empty());

        let panic = std::panic::catch_unwind(|| {
            let _ = measure_sizes(|| -> () { panic!("size-window unwind") });
        });
        assert!(panic.is_err());
        assert!(CURRENT.with(|slot| !slot.open.get()));
    }
}
