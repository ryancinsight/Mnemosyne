//! Unit tests for segment allocation and pool management.

extern crate std;

#[cfg(feature = "segment-tail-guards")]
use super::alloc::SEGMENT_TAIL_GUARD_SIZE;
#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
use super::alloc::{SEGMENT_MAPPING_SIZE, release_segment_mapping};
use super::alloc::{allocate_segment, deallocate_segment, purge_segment_pool};
use super::pool::{BackendPools, GlobalSegmentPool, HasSegmentPool};
#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
use super::stats::SegmentRelease;
use super::stats::arena_memory_stats;
use core::sync::atomic::{AtomicUsize, Ordering};
use mnemosyne_core::MemoryBackend;
#[cfg(feature = "segment-header-guards")]
use mnemosyne_core::constants::ALLOC_PAGE_BYTES;
use mnemosyne_core::constants::SEGMENT_ALIGN;
#[cfg(feature = "segment-tail-guards")]
use mnemosyne_core::constants::SEGMENT_SIZE;
use mnemosyne_core::types::Segment;
use std::boxed::Box;
use themis::NumaNodeId;

#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
use std::alloc::{Layout, alloc, dealloc};

pub(super) struct FailingReleaseBackend;

static FAILING_POOLS: BackendPools = BackendPools::new();
static FAILING_DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: test-only MemoryBackend exercising failure/guard recording paths;
// preserves contract for any live allocations handed to callers.
unsafe impl MemoryBackend for FailingReleaseBackend {
    unsafe fn allocate(_size: usize) -> *mut u8 {
        core::ptr::null_mut()
    }

    unsafe fn deallocate(_ptr: *mut u8, _size: usize) -> bool {
        FAILING_DEALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        false
    }
}

impl super::pool::private::Sealed for FailingReleaseBackend {}

impl HasSegmentPool for FailingReleaseBackend {
    fn pools() -> &'static BackendPools {
        &FAILING_POOLS
    }
}

#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
struct GuardRecordingBackend;

#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
static GUARD_POOLS: BackendPools = BackendPools::new();
#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
static GUARD_CALLS: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
static LAST_GUARD_PTR: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
static LAST_GUARD_SIZE: AtomicUsize = AtomicUsize::new(0);

#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
static GUARD_PTRS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
static GUARD_SIZES: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

/// The guard recorder and its pool are process-global, and libtest runs the
/// tail- and header-guard tests on parallel threads when both features are on
/// (`--all-features`; nextest's process-per-test isolation hides the race).
/// One test's reset of `GUARD_CALLS`/`GUARD_PTRS` or its own guard calls would
/// otherwise land inside the other's record window. Each guard test holds this
/// lock from its reset through its release.
#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
static GUARD_RECORDING_WINDOW: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Take the guard-recording window, recovering it if a sibling test panicked
/// while holding it: every holder resets the recorder before reading it, so a
/// poisoned lock carries no stale invariant.
#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
fn guard_recording_window() -> std::sync::MutexGuard<'static, ()> {
    GUARD_RECORDING_WINDOW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
// SAFETY: test-only MemoryBackend exercising failure/guard recording paths;
// preserves contract for any live allocations handed to callers.
unsafe impl MemoryBackend for GuardRecordingBackend {
    const SUPPORTS_MAKE_GUARD: bool = true;

    unsafe fn allocate(size: usize) -> *mut u8 {
        let layout = Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("segment mapping layout must be valid");
        unsafe { alloc(layout) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        let layout = Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("segment mapping layout must be valid");
        unsafe {
            dealloc(ptr, layout);
        }
        true
    }

    unsafe fn make_guard(ptr: *mut u8, size: usize) -> bool {
        let page = super::alloc::guard::native_guard_size(1).expect("native page geometry");
        assert!(
            ptr.addr().is_multiple_of(page),
            "guard address must be page aligned"
        );
        assert!(
            size != 0 && size.is_multiple_of(page),
            "guard length must cover whole pages"
        );
        let idx = GUARD_CALLS.fetch_add(1, Ordering::Relaxed);
        if idx < 2 {
            GUARD_PTRS[idx].store(ptr as usize, Ordering::Relaxed);
            GUARD_SIZES[idx].store(size, Ordering::Relaxed);
        }
        LAST_GUARD_PTR.store(ptr as usize, Ordering::Relaxed);
        LAST_GUARD_SIZE.store(size, Ordering::Relaxed);
        true
    }
}

#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
impl super::pool::private::Sealed for GuardRecordingBackend {}

#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
impl HasSegmentPool for GuardRecordingBackend {
    fn pools() -> &'static BackendPools {
        &GUARD_POOLS
    }
}

#[test]
fn purge_retains_segment_when_backend_release_fails() {
    use mnemosyne_core::types::segment::registry;

    let size = crate::SEGMENT_MAPPING_SIZE;
    let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
        .expect("segment fixture layout is valid");
    // SAFETY: `size > 0`; `raw` is live for this test and freed below.
    let raw = unsafe { std::alloc::alloc(layout) };
    assert!(!raw.is_null(), "segment fixture allocation failed");
    let segment_ptr = raw.cast::<Segment>();

    // SAFETY: `raw` is a live `SEGMENT_ALIGN`-aligned mapping of `size` bytes
    // with full provenance over the whole span, popped, unregistered, and freed below.
    unsafe {
        Segment::initialize(segment_ptr, raw, NumaNodeId::ZERO);
        crate::mapping::register_fixture_mapping(raw, size);
        FailingReleaseBackend::global_segment_pool().push_unbounded(segment_ptr);
    }

    let before = arena_memory_stats::<FailingReleaseBackend>();
    // SAFETY: `FailingReleaseBackend`'s pool holds only the live fixture above.
    unsafe { purge_segment_pool::<FailingReleaseBackend>() };
    let after = arena_memory_stats::<FailingReleaseBackend>();

    assert_eq!(after.retained_free_segments, before.retained_free_segments);
    assert_eq!(after.purge_calls, before.purge_calls + 1);
    assert_eq!(after.purged_segments, before.purged_segments);
    assert_eq!(after.purged_bytes, before.purged_bytes);
    assert_eq!(FAILING_DEALLOC_CALLS.load(Ordering::Relaxed), 1);
    assert_eq!(registry::mapping_donor(raw.addr()), raw);
    assert!(
        FailingReleaseBackend::global_segment_pool().pop().is_some(),
        "failed release segment was not retained in the pool"
    );
    // SAFETY: `raw`/`size` matches `register_fixture_mapping`, segment was popped, and no frees follow.
    unsafe {
        registry::unregister_mapping(raw, size);
        std::alloc::dealloc(raw, layout);
    }
}

#[test]
fn node_segment_pool_take_all_detaches_whole_chain_in_one_lock() {
    use crate::segment::pool::list::NodeSegmentPool;

    let pool = NodeSegmentPool::new();
    let mut segs = [
        core::mem::MaybeUninit::<Segment>::uninit(),
        core::mem::MaybeUninit::<Segment>::uninit(),
        core::mem::MaybeUninit::<Segment>::uninit(),
    ];
    for s in segs.iter_mut() {
        let p = s.as_mut_ptr();
        // SAFETY: `p` is a unique stack slot; `push_unbounded` only threads it
        // onto the pool's intrusive list. The segments are never released (the
        // test drops the pool without deallocating), so stack storage is fine.
        unsafe {
            Segment::initialize(p, p.cast(), NumaNodeId::ZERO);
            pool.push_unbounded(p);
        }
    }
    assert_eq!(pool.retained_count(), 3);

    let (mut head, count) = pool.take_all();
    assert_eq!(count, 3, "take_all must report the detached count");
    assert_eq!(
        pool.retained_count(),
        0,
        "pool must be empty after take_all"
    );

    let mut walked = 0usize;
    while !head.is_null() {
        walked += 1;
        // SAFETY: `head` is a node of the chain just detached from `pool`.
        head = unsafe {
            (*head)
                .next_free_segment
                .load(core::sync::atomic::Ordering::Relaxed)
        };
    }
    assert_eq!(
        walked, 3,
        "detached chain must contain every pushed segment"
    );

    let (empty_head, empty_count) = pool.take_all();
    assert!(empty_head.is_null());
    assert_eq!(empty_count, 0);
}

#[cfg(any(feature = "segment-tail-guards", feature = "segment-header-guards"))]
#[test]
fn fresh_segment_install_increments_guard_telemetry_and_round_trips() {
    use mnemosyne_backend::{MemoryBackendWrapper, backend_memory_stats};

    // Purge to force the OS allocation path.
    unsafe {
        purge_segment_pool::<MemoryBackendWrapper>();
    }
    let before = backend_memory_stats();

    // SAFETY: arena-managed segment allocation.
    let segment = unsafe { allocate_segment::<MemoryBackendWrapper>() }
        .expect("OS-backed segment allocation must succeed");
    let after_alloc = backend_memory_stats();

    let mut expected_guards_size = 0;
    #[cfg(feature = "segment-tail-guards")]
    {
        expected_guards_size += SEGMENT_TAIL_GUARD_SIZE;
    }
    #[cfg(feature = "segment-header-guards")]
    {
        expected_guards_size += super::alloc::SEGMENT_HEADER_GUARD_SIZE;
    }

    if after_alloc.guard_install_calls > before.guard_install_calls {
        assert!(
            after_alloc.guard_install_bytes >= before.guard_install_bytes + expected_guards_size,
            "guard_install_bytes advanced by less than expected_guards_size"
        );
    }
    assert!(
        after_alloc.current_mapped_bytes >= before.current_mapped_bytes + SEGMENT_MAPPING_SIZE,
        "current_mapped_bytes did not advance by the full segment mapping"
    );

    unsafe {
        deallocate_segment::<MemoryBackendWrapper>(segment);
        purge_segment_pool::<MemoryBackendWrapper>();
    }
    let after_release = backend_memory_stats();
    assert_eq!(
        after_release.current_mapped_bytes, before.current_mapped_bytes,
        "current_mapped_bytes did not return to baseline after release"
    );
}

#[cfg(feature = "segment-tail-guards")]
#[test]
fn fresh_segment_installs_tail_guard_in_alignment_slack() {
    let _window = guard_recording_window();
    while GuardRecordingBackend::global_segment_pool().pop().is_some() {}
    GUARD_CALLS.store(0, Ordering::Relaxed);
    for i in 0..2 {
        GUARD_PTRS[i].store(0, Ordering::Relaxed);
        GUARD_SIZES[i].store(0, Ordering::Relaxed);
    }

    let segment =
        unsafe { allocate_segment::<GuardRecordingBackend>() }.expect("segment allocation");
    let expected_guard = segment as usize + SEGMENT_SIZE;
    let expected_size = super::alloc::guard::native_guard_size(SEGMENT_TAIL_GUARD_SIZE)
        .expect("native tail guard geometry");

    // Find the tail guard in the recorded guard calls.
    let mut found = false;
    let limit = core::cmp::min(GUARD_CALLS.load(Ordering::Relaxed), 2);
    for idx in 0..limit {
        let ptr = GUARD_PTRS[idx].load(Ordering::Relaxed);
        let size = GUARD_SIZES[idx].load(Ordering::Relaxed);
        if ptr == expected_guard && size == expected_size {
            found = true;
            break;
        }
    }

    assert!(
        found,
        "tail guard was not placed immediately after the segment"
    );

    let released = unsafe { release_segment_mapping::<GuardRecordingBackend>(segment) };
    assert_eq!(released, SegmentRelease::Released);
}

#[cfg(feature = "segment-header-guards")]
#[test]
fn fresh_segment_installs_header_guard_in_page_0() {
    let _window = guard_recording_window();
    while GuardRecordingBackend::global_segment_pool().pop().is_some() {}
    GUARD_CALLS.store(0, Ordering::Relaxed);
    for i in 0..2 {
        GUARD_PTRS[i].store(0, Ordering::Relaxed);
        GUARD_SIZES[i].store(0, Ordering::Relaxed);
    }

    let segment =
        unsafe { allocate_segment::<GuardRecordingBackend>() }.expect("segment allocation");
    let expected_size =
        super::alloc::guard::native_guard_size(super::alloc::SEGMENT_HEADER_GUARD_SIZE)
            .expect("native header guard geometry");
    let expected_guard = super::alloc::guard::header_guard_offset(expected_size)
        .map(|offset| segment.addr() + offset);

    // Find the header guard in the recorded guard calls.
    let mut found = false;
    let limit = core::cmp::min(GUARD_CALLS.load(Ordering::Relaxed), 2);
    for idx in 0..limit {
        let ptr = GUARD_PTRS[idx].load(Ordering::Relaxed);
        let size = GUARD_SIZES[idx].load(Ordering::Relaxed);
        if Some(ptr) == expected_guard && size == expected_size {
            found = true;
            break;
        }
    }

    if expected_guard.is_some() {
        assert!(found, "header guard was not placed at the end of Page 0");
    } else {
        for ptr in GUARD_PTRS.iter().take(limit) {
            assert!(ptr.load(Ordering::Relaxed) >= segment.addr() + ALLOC_PAGE_BYTES);
        }
    }

    let released = unsafe { release_segment_mapping::<GuardRecordingBackend>(segment) };
    assert_eq!(released, SegmentRelease::Released);
}

#[test]
fn test_concurrent_aba_safeness() {
    use std::sync::Arc;
    use std::sync::Barrier;
    use std::thread;

    let pool = Arc::new(GlobalSegmentPool::new());
    let barrier = Arc::new(Barrier::new(4));

    let mut segments = std::vec::Vec::new();
    for i in 0..10 {
        let raw = (0x10000 + i * 0x1000) as *mut u8;
        // SAFETY: an all-zero bit pattern is a valid starting value for the
        // initializer to overwrite.
        let seg_ptr: *mut Segment = Box::into_raw(Box::new(unsafe { core::mem::zeroed() }));
        // SAFETY: `seg_ptr` is the live Box allocation just created.
        unsafe { Segment::initialize(seg_ptr, raw, NumaNodeId::ZERO) };
        segments.push(seg_ptr);
    }

    for &seg in &segments {
        unsafe { pool.push_unbounded(seg) };
    }

    let mut handles = std::vec::Vec::new();
    for _ in 0..4 {
        let pool_clone = Arc::clone(&pool);
        let barrier_clone = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier_clone.wait();
            for _ in 0..2000 {
                if let Some(seg) = pool_clone.pop() {
                    unsafe { pool_clone.push_unbounded(seg) };
                }
            }
        }));
    }

    for h in handles {
        h.join().expect("thread failed");
    }

    // Clean up dummy segments
    while let Some(seg) = pool.pop() {
        unsafe {
            let _ = Box::from_raw(seg);
        }
    }
}

struct FirstAllocationFailsBackend;

static FIRST_ALLOCATION_FAILS_POOLS: BackendPools = BackendPools::new();
static FIRST_ALLOCATION_FAILS_CALLS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: test-only MemoryBackend exercising failure/guard recording paths;
// preserves contract for any live allocations handed to callers.
unsafe impl MemoryBackend for FirstAllocationFailsBackend {
    unsafe fn allocate(size: usize) -> *mut u8 {
        // Simulate a transient OS allocation failure (e.g. a working-set
        // spike the retained pool is holding address space against) on the
        // very first call; every later call allocates for real.
        if FIRST_ALLOCATION_FAILS_CALLS.fetch_add(1, Ordering::Relaxed) == 0 {
            return core::ptr::null_mut();
        }
        let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("segment mapping layout must be valid");
        unsafe { std::alloc::alloc(layout) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("segment mapping layout must be valid");
        unsafe {
            std::alloc::dealloc(ptr, layout);
        }
        true
    }
}

impl super::pool::private::Sealed for FirstAllocationFailsBackend {}

impl HasSegmentPool for FirstAllocationFailsBackend {
    fn pools() -> &'static BackendPools {
        &FIRST_ALLOCATION_FAILS_POOLS
    }
}

#[test]
fn first_os_allocation_failure_purges_and_retries() {
    FIRST_ALLOCATION_FAILS_CALLS.store(0, Ordering::Relaxed);
    let before = arena_memory_stats::<FirstAllocationFailsBackend>();

    // SAFETY: FirstAllocationFailsBackend is a valid HasSegmentPool
    // implementor with its own private pools; this exercises the OOM
    // purge-and-retry path in `allocate_segment` exactly as production code
    // takes it when the OS declines the first mapping request.
    let segment = unsafe { allocate_segment::<FirstAllocationFailsBackend>() };

    let segment =
        segment.expect("purge-and-retry must recover a transient first-allocation failure");
    assert_eq!(
        segment as usize % SEGMENT_ALIGN,
        0,
        "the retried mapping must yield a SEGMENT_ALIGN-aligned segment"
    );
    assert_eq!(
        FIRST_ALLOCATION_FAILS_CALLS.load(Ordering::Relaxed),
        2,
        "bounded to one retry: the first B::allocate call fails, the second succeeds"
    );

    let after = arena_memory_stats::<FirstAllocationFailsBackend>();
    assert_eq!(
        after.purge_calls,
        before.purge_calls + 1,
        "the retry path must purge the retained pool exactly once before retrying"
    );
    assert_eq!(
        after.oom_retries,
        before.oom_retries + 1,
        "the OOM retry counter must move exactly once"
    );
    assert_eq!(
        after.oom_retry_successes,
        before.oom_retry_successes + 1,
        "the retry succeeded, so the success counter must move too"
    );

    unsafe {
        deallocate_segment::<FirstAllocationFailsBackend>(segment);
    }
}
