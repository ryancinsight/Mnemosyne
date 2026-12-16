use mnemosyne_arena::AlignedVec;
use mnemosyne_arena::scratch::DEFAULT_SCRATCH_ALIGN;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

// A distinct layout isolates the test buffer from the harness's allocations.
const BUFFER_LEN: usize = 32_789;
static LIVE_BUFFERS: AtomicUsize = AtomicUsize::new(0);

struct TrackingAllocator;

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

// SAFETY: Requests and their matching deallocations are forwarded to System.
unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: GlobalAlloc supplies a valid nonzero layout.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() && layout.size() == BUFFER_LEN && layout.align() == DEFAULT_SCRATCH_ALIGN
        {
            LIVE_BUFFERS.fetch_add(1, Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The caller provides the live pointer and matching layout.
        unsafe { System.dealloc(ptr, layout) };
        if layout.size() == BUFFER_LEN && layout.align() == DEFAULT_SCRATCH_ALIGN {
            LIVE_BUFFERS.fetch_sub(1, Relaxed);
        }
    }
}

struct ObserveDrop<'a> {
    during_callback: &'a Cell<usize>,
    during_drop: &'a Cell<usize>,
}

impl ObserveDrop<'_> {
    fn stop(&self) -> u8 {
        self.during_callback.set(LIVE_BUFFERS.load(Relaxed));
        panic!("stop construction");
    }
}

impl Drop for ObserveDrop<'_> {
    fn drop(&mut self) {
        self.during_drop.set(LIVE_BUFFERS.load(Relaxed));
    }
}

#[test]
fn from_fn_releases_the_buffer_before_dropping_the_unwinding_callback() {
    let during_callback = Cell::new(usize::MAX);
    let during_drop = Cell::new(usize::MAX);
    let observer = ObserveDrop {
        during_callback: &during_callback,
        during_drop: &during_drop,
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        AlignedVec::from_fn(BUFFER_LEN, move |_| observer.stop())
    }));
    assert!(result.is_err());
    assert_eq!(during_callback.get(), 1);
    assert_eq!(during_drop.get(), 0);
}
