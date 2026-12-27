//! Segment telemetry tests: `decommit` slack and `page_reset` bounds are
//! recorded on the active backend and propagated to the segment pool.

#[cfg(feature = "segment-tail-guards")]
use super::alloc::SEGMENT_TAIL_GUARD_SIZE;
use super::alloc::{
    allocate_segment, deallocate_segment, release_segment_mapping, reset_segment_pool,
};
use super::pool::{BackendPools, HasSegmentPool};
use super::stats::SegmentRelease;
use core::sync::atomic::{AtomicUsize, Ordering};
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, SEGMENT_ALIGN, SEGMENT_SIZE};

struct DecommitRecordingBackend;

static DECOMMIT_POOLS: BackendPools = BackendPools::new();
static DECOMMIT_CALLS: AtomicUsize = AtomicUsize::new(0);
static DECOMMIT_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: test-only telemetry-recording MemoryBackend; preserves allocation
// and release-reporting invariants for the test fixtures.
unsafe impl MemoryBackend for DecommitRecordingBackend {
    const SUPPORTS_DECOMMIT: bool = true;

    unsafe fn allocate(size: usize) -> *mut u8 {
        let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("segment mapping layout must be valid");
        // SAFETY: `MemoryBackend::allocate` requires a non-zero `size`, so
        // `layout` has non-zero size as `std::alloc::alloc` requires. The
        // caller owns the returned block and releases it through
        // `deallocate` with the same `size`.
        unsafe { std::alloc::alloc(layout) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("segment mapping layout must be valid");
        // SAFETY: `MemoryBackend::deallocate` requires `ptr` to come from
        // `allocate` with this `size`. `allocate` built its layout from the
        // same `size` and `SEGMENT_ALIGN`, so `layout` equals the layout the
        // block was allocated with.
        unsafe {
            std::alloc::dealloc(ptr, layout);
        }
        true
    }

    unsafe fn decommit(ptr: *mut u8, size: usize) -> bool {
        #[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
        {
            let page = super::alloc::guard::native_guard_size(1).expect("native page geometry");
            assert!(
                ptr.addr().is_multiple_of(page),
                "decommit address must be page aligned"
            );
            assert!(
                size.is_multiple_of(page),
                "decommit length must cover whole pages"
            );
        }
        #[cfg(not(any(feature = "segment-tail-guards", feature = "segment-header-guards")))]
        let _ = ptr;
        DECOMMIT_CALLS.fetch_add(1, Ordering::Relaxed);
        DECOMMIT_BYTES.fetch_add(size, Ordering::Relaxed);
        true
    }
}

impl super::pool::private::Sealed for DecommitRecordingBackend {}

impl HasSegmentPool for DecommitRecordingBackend {
    fn pools() -> &'static BackendPools {
        &DECOMMIT_POOLS
    }
}

#[test]
fn test_segment_tail_slack_decommit() {
    while DecommitRecordingBackend::global_segment_pool()
        .pop()
        .is_some()
    {}
    DECOMMIT_CALLS.store(0, Ordering::Relaxed);
    DECOMMIT_BYTES.store(0, Ordering::Relaxed);

    // SAFETY: `DecommitRecordingBackend` implements `HasSegmentPool` over its
    // own static pool, which the loop above emptied. The segment is therefore
    // freshly mapped from this backend, and this test is its sole owner until
    // it is released below.
    let segment =
        unsafe { allocate_segment::<DecommitRecordingBackend>() }.expect("segment allocation");

    let calls = DECOMMIT_CALLS.load(Ordering::Relaxed);
    let bytes = DECOMMIT_BYTES.load(Ordering::Relaxed);
    assert!(
        calls >= 1,
        "Expected at least 1 decommit call for slack memory, got {}",
        calls
    );
    #[cfg(not(feature = "segment-tail-guards"))]
    let guard_bytes = 0;
    #[cfg(feature = "segment-tail-guards")]
    let guard_bytes = super::alloc::guard::native_guard_size(SEGMENT_TAIL_GUARD_SIZE).unwrap_or(0);
    assert_eq!(
        bytes,
        SEGMENT_SIZE - guard_bytes,
        "all alignment slack outside the complete guard must be decommitted"
    );

    // SAFETY: `segment` was returned by `allocate_segment` for this same
    // backend, is initialized, has not been pushed to the pool, and no other
    // reference to it exists, so releasing its mapping is sound.
    let released = unsafe { release_segment_mapping::<DecommitRecordingBackend>(segment) };
    assert_eq!(released, SegmentRelease::Released);
}

struct ResetRecordingBackend;

static RESET_POOLS: BackendPools = BackendPools::new();
static RESET_CALLS: AtomicUsize = AtomicUsize::new(0);
static LAST_RESET_PTR: AtomicUsize = AtomicUsize::new(0);
static LAST_RESET_SIZE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: test-only telemetry-recording MemoryBackend; preserves allocation
// and release-reporting invariants for the test fixtures.
unsafe impl MemoryBackend for ResetRecordingBackend {
    const SUPPORTS_PAGE_RESET: bool = true;

    unsafe fn allocate(size: usize) -> *mut u8 {
        let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("segment mapping layout must be valid");
        // SAFETY: `MemoryBackend::allocate` requires a non-zero `size`, so
        // `layout` has non-zero size as `std::alloc::alloc` requires. The
        // caller owns the returned block and releases it through
        // `deallocate` with the same `size`.
        unsafe { std::alloc::alloc(layout) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("segment mapping layout must be valid");
        // SAFETY: `MemoryBackend::deallocate` requires `ptr` to come from
        // `allocate` with this `size`. `allocate` built its layout from the
        // same `size` and `SEGMENT_ALIGN`, so `layout` equals the layout the
        // block was allocated with.
        unsafe {
            std::alloc::dealloc(ptr, layout);
        }
        true
    }

    unsafe fn page_reset(ptr: *mut u8, size: usize) -> bool {
        RESET_CALLS.fetch_add(1, Ordering::Relaxed);
        LAST_RESET_PTR.store(ptr.addr(), Ordering::Relaxed);
        LAST_RESET_SIZE.store(size, Ordering::Relaxed);
        true
    }
}

impl super::pool::private::Sealed for ResetRecordingBackend {}

impl HasSegmentPool for ResetRecordingBackend {
    fn pools() -> &'static BackendPools {
        &RESET_POOLS
    }
}

#[test]
fn test_reset_segment_pool_propagates_correct_bounds() {
    use mnemosyne_core::options::{MnemosyneOptions, set_options};

    // This test needs the pool to actually retain the freed segment, so it
    // establishes retention rather than inheriting whatever the build's
    // default happens to be. Under Miri that default is deliberately 0
    // (options.rs suppresses retention to keep leak evidence focused), which
    // would leave nothing for `reset_segment_pool` to reset and fail the
    // call-count assertion without any defect being present.
    set_options(
        MnemosyneOptions::default()
            .with_max_retained_segments(mnemosyne_core::constants::MAX_RETAINED_SEGMENTS_LIMIT),
    );

    while ResetRecordingBackend::global_segment_pool().pop().is_some() {}
    RESET_CALLS.store(0, Ordering::Relaxed);
    LAST_RESET_PTR.store(0, Ordering::Relaxed);
    LAST_RESET_SIZE.store(0, Ordering::Relaxed);

    // SAFETY: `ResetRecordingBackend` implements `HasSegmentPool` over its
    // own static pool, which the loop above emptied, so the segment is
    // freshly mapped from this backend and this test is its sole owner.
    let segment =
        unsafe { allocate_segment::<ResetRecordingBackend>() }.expect("segment allocation");

    // Push it back to the pool to make it eligible for reset
    // SAFETY: `segment` came from `allocate_segment` for this same backend,
    // is initialized, and is exclusively owned by this test. Ownership moves
    // to the pool here; later uses of `segment` only read its address and
    // never dereference it.
    unsafe {
        deallocate_segment::<ResetRecordingBackend>(segment);
    }

    // SAFETY: the only segment in this backend's private pool is the valid,
    // initialized one pushed above, and nothing else allocates from or
    // touches that pool or the segment's pages while the reset runs, so the
    // reset races with no reader or writer.
    unsafe {
        reset_segment_pool::<ResetRecordingBackend>();
    }

    let calls = RESET_CALLS.load(Ordering::Relaxed);
    let last_ptr = LAST_RESET_PTR.load(Ordering::Relaxed);
    let last_size = LAST_RESET_SIZE.load(Ordering::Relaxed);

    assert_eq!(calls, 1, "expected exactly 1 page_reset call");
    assert_eq!(
        last_ptr,
        segment.addr() + ALLOC_PAGE_BYTES,
        "expected page_reset pointer to match segment pointer plus ALLOC_PAGE_BYTES"
    );
    assert_eq!(
        last_size,
        SEGMENT_SIZE - ALLOC_PAGE_BYTES,
        "expected page_reset size to match SEGMENT_SIZE minus ALLOC_PAGE_BYTES"
    );

    // Clean up
    let popped = ResetRecordingBackend::global_segment_pool()
        .pop()
        .expect("segment must be in the pool");
    // SAFETY: `popped` was just removed from this backend's pool, so it is a
    // valid, initialized segment allocated by this backend that nothing else
    // references; releasing its mapping is sound.
    let released = unsafe { release_segment_mapping::<ResetRecordingBackend>(popped) };
    assert_eq!(released, SegmentRelease::Released);

    // Restore the build's default so this test leaves no global option state
    // behind for anything sharing the process.
    set_options(MnemosyneOptions::default());
}
