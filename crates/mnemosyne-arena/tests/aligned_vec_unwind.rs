use mnemosyne_arena::AlignedVec;
use mnemosyne_arena::scratch::DEFAULT_SCRATCH_ALIGN;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

// A distinct layout isolates the test buffer from the harness's allocations.
const BUFFER_LEN: usize = 32_789;
static LIVE_BUFFERS: AtomicUsize = AtomicUsize::new(0);

#[cfg(feature = "bytemuck")]
static ALIGNED_REQUESTS: AtomicUsize = AtomicUsize::new(0);

#[cfg(feature = "bytemuck")]
#[repr(align(256))]
#[derive(Clone, Copy, bytemuck::Zeroable)]
struct Marker;

struct TrackingAllocator;

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

// SAFETY: Requests and their matching deallocations are forwarded to System.
unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: GlobalAlloc supplies a valid nonzero layout.
        let ptr = unsafe { System.alloc(layout) };
        #[cfg(feature = "bytemuck")]
        if layout.align() == align_of::<Marker>() {
            ALIGNED_REQUESTS.fetch_add(1, Relaxed);
        }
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

#[cfg(feature = "bytemuck")]
#[test]
fn zero_sized_scratch_tracks_capacity_without_requesting_storage() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_test_writer()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    let before = tracing::info_span!("arrange").in_scope(|| {
        // Positive control with the same alignment and a nonempty layout.
        let start = ALIGNED_REQUESTS.load(Relaxed);
        let control = AlignedVec::<(Marker, u8)>::with_capacity(1);
        core::hint::black_box(control.as_ptr());
        drop(control);
        assert_eq!(ALIGNED_REQUESTS.load(Relaxed), start + 1);
        start + 1
    });
    tracing::info_span!("act").in_scope(|| {
        let mut buf = AlignedVec::<Marker>::with_capacity(2);
        assert_eq!((buf.len(), buf.capacity()), (0, 2));
        buf.ensure_len(2);
        buf.push(Marker);
        assert_eq!((buf.len(), buf.capacity()), (3, 4));
        buf.shrink_to(1);
        assert_eq!((buf.len(), buf.capacity()), (1, 1));
        assert!(buf.as_ptr().is_aligned());
        buf.shrink_to(0);
        assert_eq!((buf.len(), buf.capacity()), (0, 0));
        let full = AlignedVec::<Marker>::zeroed(usize::MAX);
        assert_eq!(full.as_slice().len(), usize::MAX);
        let pool = mnemosyne_arena::ScratchPool::<Marker>::new();
        // SAFETY: write all three markers before the pointer expires.
        unsafe {
            pool.with_scratch_uninit(3, |raw| {
                assert_eq!(raw.len(), 3);
                raw.cast::<Marker>().write_bytes(0, 3);
            });
        }
        pool.with_scratch(5, |slice| {
            assert_eq!(slice.len(), 5);
            assert!(slice.as_ptr().is_aligned());
        });
        pool.shrink_all_slots();
    });
    tracing::info_span!("assert").in_scope(|| {
        assert_eq!(ALIGNED_REQUESTS.load(Relaxed), before);
    });
}
