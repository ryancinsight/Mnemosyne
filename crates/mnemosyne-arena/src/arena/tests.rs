extern crate std;

use super::*;
use crate::segment::pool::BackendPools;
use core::sync::atomic::{AtomicUsize, Ordering};
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::constants::SEGMENT_SIZE;
use themis::NumaNodeId;

struct FailingHugeReleaseBackend;

static FAILING_HUGE_POOLS: BackendPools = BackendPools::new();
static FAILING_HUGE_DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// SAFETY: test-only MemoryBackend exercising huge-allocation release and
// decommit telemetry; preserves contract for live test mappings.
unsafe impl MemoryBackend for FailingHugeReleaseBackend {
    unsafe fn allocate(_size: usize) -> *mut u8 {
        core::ptr::null_mut()
    }

    unsafe fn deallocate(_ptr: *mut u8, _size: usize) -> bool {
        FAILING_HUGE_DEALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        false
    }
}

impl crate::segment::pool::private::Sealed for FailingHugeReleaseBackend {}

impl HasSegmentPool for FailingHugeReleaseBackend {
    fn pools() -> &'static BackendPools {
        &FAILING_HUGE_POOLS
    }
}

#[test]
fn huge_allocation_metadata_slot_round_trips_across_alignments() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::MemoryBackendWrapper;
    // The fast path in `thread_alloc` already routes any `align > 16` to
    // `allocate_large_or_huge`, but the function itself must remain sound
    // for the full grid of power-of-two alignments the upstream layout
    // contract permits. We cover the entire spread from sub-pointer-size
    // alignment up to multi-page alignment.
    for &align in &[1usize, 2, 4, 8, 16, 64, 4096, 64 * 1024, 1024 * 1024] {
        let size = 4 * 1024 * 1024;
        // SAFETY: size is non-zero and align is a power of two.
        let user_ptr = unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(size, align, true) };
        assert!(!user_ptr.is_null(), "allocation failed for align {align}");
        assert_eq!(
            (user_ptr as usize) % align,
            0,
            "user pointer not aligned to {align}"
        );
        assert_eq!(
            (user_ptr as usize) % core::mem::align_of::<*mut Segment>(),
            0,
            "user pointer not pointer-aligned for metadata slot"
        );

        // Recover the segment via the metadata slot exactly the way the
        // free path does, and verify it points to the segment header
        // whose `raw_alloc_ptr` covers the user pointer.
        let recovered = unsafe { *((user_ptr as *mut *mut Segment).sub(1)) };
        assert!(
            !recovered.is_null(),
            "metadata slot returned a null segment pointer for align {align}"
        );
        let raw_ptr = unsafe { (*recovered).raw_alloc_ptr };
        let huge_size = unsafe { (*recovered).huge_mapping_bytes.get() };
        assert!(
            raw_ptr as usize <= user_ptr as usize,
            "raw_ptr {raw_ptr:?} above user_ptr {user_ptr:?} for align {align}"
        );
        assert!(
            user_ptr as usize + size <= raw_ptr as usize + huge_size,
            "payload [{user_ptr:?}, +{size}) escapes mapping [{raw_ptr:?}, +{huge_size}) for align {align}"
        );
        let metadata_addr = (user_ptr as usize) - core::mem::size_of::<*mut Segment>();
        assert!(
            metadata_addr >= recovered as usize,
            "metadata slot {metadata_addr:#x} precedes segment header {:#x} for align {align}",
            recovered as usize
        );
        assert!(
            metadata_addr < user_ptr as usize,
            "metadata slot {metadata_addr:#x} not strictly before user_ptr {user_ptr:?} for align {align}"
        );

        // SAFETY: round-trip release using the resolved segment pointer.
        let released =
            unsafe { deallocate_large_or_huge::<MemoryBackendWrapper>(user_ptr, recovered) };
        assert!(released, "huge release failed for align {align}");
    }
}

#[test]
fn huge_allocation_rejects_non_power_of_two_alignment() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::MemoryBackendWrapper;

    for &align in &[0usize, 3, 6, 12, 24, 48, 96] {
        // SAFETY: this verifies local validation rejects invalid alignments
        // before any backend allocation can be observed by callers.
        let user_ptr = unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(4096, align, true) };
        assert!(
            user_ptr.is_null(),
            "invalid alignment {align} should be rejected"
        );
    }
}

#[test]
fn huge_allocation_consumes_tight_mapping_size() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::{MemoryBackendWrapper, backend_memory_stats};
    unsafe {
        crate::segment::purge_segment_pool::<MemoryBackendWrapper>();
    }
    // The tight mapping formula reserves exactly
    // `size + SEGMENT_ALIGN + max(alignment, ALLOC_PAGE_BYTES)`. Verify the backend
    // counter observed precisely that increment, so future regressions
    // that re-introduce the SEGMENT_SIZE-of-slack would fail loudly.
    let size = 4 * 1024 * 1024;
    let align = 8;
    let expected = size + SEGMENT_ALIGN + core::cmp::max(align, ALLOC_PAGE_BYTES);

    let before = backend_memory_stats();
    // SAFETY: power-of-two alignment, non-zero size.
    let user_ptr = unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(size, align, true) };
    assert!(
        !user_ptr.is_null(),
        "tight-mapping huge allocation returned null"
    );
    let during = backend_memory_stats();

    let mapped = during.current_mapped_bytes - before.current_mapped_bytes;
    assert_eq!(
        mapped, expected,
        "huge allocation slack regressed: mapped {mapped} bytes vs expected {expected}"
    );

    // Round-trip release; the safety contract is preserved.
    let recovered = unsafe { *((user_ptr as *mut *mut Segment).sub(1)) };
    let released = unsafe { deallocate_large_or_huge::<MemoryBackendWrapper>(user_ptr, recovered) };
    assert!(
        released,
        "tight-mapping round-trip release reported failure"
    );
}

#[test]
fn huge_allocation_rejects_alignment_above_segment_size() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::MemoryBackendWrapper;

    // SAFETY: this verifies local validation rejects alignments that would
    // break segment-rounding free classification.
    let user_ptr =
        unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(4096, SEGMENT_SIZE * 2, true) };
    assert!(
        user_ptr.is_null(),
        "above-segment alignment was accepted: {user_ptr:?}"
    );
}

#[test]
fn huge_allocation_rejects_zero_size() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::MemoryBackendWrapper;

    // SAFETY: this verifies local validation rejects zero-size direct
    // arena requests before backend allocation.
    let user_ptr = unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(0, 8, true) };
    assert!(
        user_ptr.is_null(),
        "zero-size huge allocation returned {user_ptr:?}"
    );
}

#[test]
fn huge_allocation_rejects_request_exceeding_layout_bound() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::MemoryBackendWrapper;

    // SAFETY: this verifies local validation rejects payloads whose
    // required mapping would exceed the pointer-offset-safe allocation
    // bound before any backend allocation attempt.
    let user_ptr =
        unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(MAX_ALLOC_SIZE, 8, true) };
    assert!(
        user_ptr.is_null(),
        "MAX_ALLOC_SIZE huge allocation reached backend and returned {user_ptr:?}"
    );
}

#[test]
fn huge_deallocation_returns_backend_release_status() {
    use mnemosyne_core::constants::SEGMENT_ALIGN;
    use mnemosyne_core::types::segment::registry;

    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    let size = SEGMENT_SIZE * 10;
    let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
        .expect("10-segment huge layout is valid");
    // SAFETY: `size > 0`; `raw` is live for this test and freed below.
    let raw = unsafe { std::alloc::alloc(layout) };
    assert!(!raw.is_null(), "huge fixture allocation failed");
    let segment_ptr = raw.cast::<Segment>();

    // SAFETY: `raw` is a live `SEGMENT_ALIGN`-aligned mapping of `size` bytes
    // with full provenance over the whole span, unregistered and freed below.
    unsafe {
        Segment::initialize(segment_ptr, raw, NumaNodeId::ZERO);
        (*segment_ptr).huge_mapping_bytes = mnemosyne_core::HugeMappingBytes::new(size);
        crate::mapping::register_fixture_mapping(raw, size);
    }

    // SAFETY: `raw` and `segment_ptr` originate from the initialized fixture
    // mapping above and no other thread frees it concurrently.
    let released =
        unsafe { deallocate_large_or_huge::<FailingHugeReleaseBackend>(raw, segment_ptr) };

    assert!(!released, "failing huge release backend reported success");
    assert_eq!(FAILING_HUGE_DEALLOC_CALLS.load(Ordering::Relaxed), 1);
    assert_eq!(registry::mapping_donor(raw.addr()), raw);

    // SAFETY: `raw`/`size` matches `register_fixture_mapping` above, no frees
    // follow, and `raw` is released immediately afterwards.
    unsafe {
        registry::unregister_mapping(raw, size);
        std::alloc::dealloc(raw, layout);
    }
    assert!(registry::mapping_donor(raw.addr()).is_null());
}

struct DecommitRecordingHugeBackend;

static DECOMMIT_HUGE_POOLS: BackendPools = BackendPools::new();
static DECOMMIT_HUGE_CALLS: AtomicUsize = AtomicUsize::new(0);
static DECOMMIT_HUGE_BYTES: AtomicUsize = AtomicUsize::new(0);
static DECOMMIT_TAIL_START: AtomicUsize = AtomicUsize::new(0);
static COMMIT_HUGE_CALLS: AtomicUsize = AtomicUsize::new(0);
static COMMIT_HUGE_BYTES: AtomicUsize = AtomicUsize::new(0);
static FAIL_COMMIT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

// SAFETY: test-only MemoryBackend exercising huge-allocation release and
// decommit telemetry; preserves contract for live test mappings.
unsafe impl MemoryBackend for DecommitRecordingHugeBackend {
    const SUPPORTS_DECOMMIT: bool = true;

    unsafe fn allocate(size: usize) -> *mut u8 {
        let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("huge mapping layout must be valid");
        unsafe { std::alloc::alloc(layout) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
            .expect("huge mapping layout must be valid");
        unsafe {
            std::alloc::dealloc(ptr, layout);
        }
        true
    }

    unsafe fn decommit(ptr: *mut u8, size: usize) -> bool {
        DECOMMIT_HUGE_CALLS.fetch_add(1, Ordering::Relaxed);
        DECOMMIT_HUGE_BYTES.fetch_add(size, Ordering::Relaxed);
        DECOMMIT_TAIL_START.store(ptr.addr(), Ordering::Relaxed);
        true
    }

    unsafe fn commit(_ptr: *mut u8, size: usize) -> bool {
        if FAIL_COMMIT.load(Ordering::Relaxed) {
            return false;
        }
        COMMIT_HUGE_CALLS.fetch_add(1, Ordering::Relaxed);
        COMMIT_HUGE_BYTES.fetch_add(size, Ordering::Relaxed);
        true
    }
}

impl crate::segment::pool::private::Sealed for DecommitRecordingHugeBackend {}

impl HasSegmentPool for DecommitRecordingHugeBackend {
    fn pools() -> &'static BackendPools {
        &DECOMMIT_HUGE_POOLS
    }
}

#[test]
fn huge_allocation_decommits_tail_slack() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    DECOMMIT_HUGE_CALLS.store(0, Ordering::Relaxed);
    DECOMMIT_HUGE_BYTES.store(0, Ordering::Relaxed);
    DECOMMIT_TAIL_START.store(0, Ordering::Relaxed);
    COMMIT_HUGE_CALLS.store(0, Ordering::Relaxed);
    COMMIT_HUGE_BYTES.store(0, Ordering::Relaxed);
    FAIL_COMMIT.store(false, Ordering::Relaxed);

    let size = 4 * 1024 * 1024;
    let align = 8;
    let user_ptr =
        unsafe { allocate_large_or_huge::<DecommitRecordingHugeBackend>(size, align, true) };
    assert!(!user_ptr.is_null());

    let calls = DECOMMIT_HUGE_CALLS.load(Ordering::Relaxed);
    let bytes = DECOMMIT_HUGE_BYTES.load(Ordering::Relaxed);
    let tail_start = DECOMMIT_TAIL_START.load(Ordering::Relaxed);

    assert!(calls >= 1, "Expected at least 1 decommit call, got {calls}");
    assert!(
        bytes >= SEGMENT_SIZE,
        "Expected at least {SEGMENT_SIZE} bytes decommitted, got {bytes}"
    );

    let recovered = unsafe { *((user_ptr as *mut *mut Segment).sub(1)) };
    let suffix = unsafe { (*recovered).huge_mapping_suffix_from(user_ptr) };
    assert!(
        user_ptr.addr() + suffix <= tail_start,
        "usable suffix {suffix} enters decommitted tail starting at {tail_start:#x}"
    );
    // Simulate a deeper prior decommit so the pooled segment must re-commit on reuse.
    let deep_tail = unsafe { (*recovered).huge_mapping_bytes.get() } - 2 * 1024 * 1024;
    unsafe { (*recovered).set_huge_decommitted_tail_bytes(deep_tail) };
    let released =
        unsafe { deallocate_large_or_huge::<DecommitRecordingHugeBackend>(user_ptr, recovered) };
    assert!(released);

    let reused =
        unsafe { allocate_large_or_huge::<DecommitRecordingHugeBackend>(size, align, false) };
    assert!(!reused.is_null());
    assert!(COMMIT_HUGE_CALLS.load(Ordering::Relaxed) >= 1);
    assert!(COMMIT_HUGE_BYTES.load(Ordering::Relaxed) > 0);
    let reused_seg = unsafe { *(reused.cast::<*mut Segment>().sub(1)) };
    unsafe { (*reused_seg).set_huge_decommitted_tail_bytes(deep_tail) };
    assert!(unsafe {
        deallocate_large_or_huge::<DecommitRecordingHugeBackend>(reused, reused_seg)
    });

    // Verify commit failure releases the cached mapping and returns null.
    FAIL_COMMIT.store(true, Ordering::Relaxed);
    let failed =
        unsafe { allocate_large_or_huge::<DecommitRecordingHugeBackend>(size, align, false) };
    FAIL_COMMIT.store(false, Ordering::Relaxed);
    assert!(failed.is_null());
    unsafe {
        <DecommitRecordingHugeBackend as HasSegmentPool>::global_huge_pool()
            .purge::<DecommitRecordingHugeBackend>();
    }
}

#[test]
fn test_huge_allocation_caching_and_purging() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::{MemoryBackendWrapper, backend_memory_stats};

    // Clear any existing cached blocks in the pool
    unsafe {
        crate::segment::purge_segment_pool::<MemoryBackendWrapper>();
    }

    let size = 4 * 1024 * 1024;
    let align = 8;

    let stats_start = backend_memory_stats();

    // 1. First allocation: OS-backed
    let ptr1 = unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(size, align, false) };
    assert!(!ptr1.is_null());

    let stats_alloc1 = backend_memory_stats();
    assert!(stats_alloc1.current_mapped_bytes > stats_start.current_mapped_bytes);

    let segment1 = unsafe { *((ptr1 as *mut *mut Segment).sub(1)) };
    let raw_ptr1 = unsafe { (*segment1).raw_alloc_ptr };

    // Deallocate: pushes to cache (mapped bytes should NOT decrease)
    let released1 = unsafe { deallocate_large_or_huge::<MemoryBackendWrapper>(ptr1, segment1) };
    assert!(released1);

    let stats_dealloc1 = backend_memory_stats();
    assert_eq!(
        stats_dealloc1.current_mapped_bytes,
        stats_alloc1.current_mapped_bytes
    );

    // 2. Second allocation: should reuse the cached block (mapped bytes should NOT increase)
    let ptr2 = unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(size, align, false) };
    assert!(!ptr2.is_null());

    let stats_alloc2 = backend_memory_stats();
    assert_eq!(
        stats_alloc2.current_mapped_bytes,
        stats_alloc1.current_mapped_bytes
    );

    let segment2 = unsafe { *((ptr2 as *mut *mut Segment).sub(1)) };
    let raw_ptr2 = unsafe { (*segment2).raw_alloc_ptr };

    assert_eq!(
        raw_ptr2, raw_ptr1,
        "Second allocation did not reuse the cached block"
    );

    // Deallocate again
    let released2 = unsafe { deallocate_large_or_huge::<MemoryBackendWrapper>(ptr2, segment2) };
    assert!(released2);

    // 3. Purge: must free the cached block back to the OS (mapped bytes should decrease)
    unsafe {
        crate::segment::purge_segment_pool::<MemoryBackendWrapper>();
    }

    let stats_purged = backend_memory_stats();
    assert_eq!(
        stats_purged.current_mapped_bytes,
        stats_start.current_mapped_bytes
    );

    // 4. Third allocation: should be a fresh OS allocation
    let ptr3 = unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(size, align, false) };
    assert!(!ptr3.is_null());

    let segment3 = unsafe { *((ptr3 as *mut *mut Segment).sub(1)) };

    // Clean up
    let released3 = unsafe { deallocate_large_or_huge::<MemoryBackendWrapper>(ptr3, segment3) };
    assert!(released3);
    unsafe {
        crate::segment::purge_segment_pool::<MemoryBackendWrapper>();
    }
}

/// The advised range for a mapping laid out as `allocate_large_or_huge` does.
fn advised_range(raw_addr: usize, size: usize, align: usize) -> Option<(usize, usize)> {
    let (mapping_size, align) =
        derive_large_or_huge_layout(size, align).expect("test request must be valid");
    let user_addr = payload_address(raw_addr, align).expect("test address must not overflow");
    huge_page_range(
        raw_addr,
        user_addr,
        user_addr + size,
        raw_addr + mapping_size,
    )
}

#[test]
fn huge_page_range_covers_only_chunks_the_payload_fills() {
    const KIB: usize = 1024;
    const BASE: usize = 64 * SEGMENT_SIZE;

    // Payloads under half a chunk get no huge page.
    assert_eq!(advised_range(BASE, 20 * KIB, 64), None);
    assert_eq!(advised_range(BASE, 768 * KIB, 64), None);
    // Half a chunk or more takes the whole mapping, so it joins its neighbours.
    let end = |raw: usize, size, align| {
        raw + derive_large_or_huge_layout(size, align)
            .expect("test request must be valid")
            .0
    };
    let half = SEGMENT_SIZE / 2;
    assert_eq!(
        advised_range(BASE, half, 64),
        Some((BASE, end(BASE, half, 64)))
    );
    // The 64 KiB a 2 MiB payload spills past the first chunk stays on base pages.
    assert_eq!(
        advised_range(BASE, SEGMENT_SIZE, 64),
        Some((BASE, BASE + SEGMENT_SIZE))
    );
    // A last chunk that is half filled joins the full ones.
    let size = SEGMENT_SIZE + half;
    assert_eq!(
        advised_range(BASE, size, 64),
        Some((BASE, end(BASE, size, 64)))
    );
    // Head slack below the first aligned chunk belongs to the range.
    let raw = BASE + 16 * KIB;
    assert_eq!(
        advised_range(raw, SEGMENT_SIZE, 64),
        Some((raw, BASE + 2 * SEGMENT_SIZE))
    );
    // Segment-aligned payloads leave the header's own chunk on base pages.
    assert_eq!(
        advised_range(BASE, SEGMENT_SIZE, SEGMENT_SIZE),
        Some((BASE + SEGMENT_SIZE, BASE + 2 * SEGMENT_SIZE))
    );
}

#[test]
fn huge_page_range_stays_inside_the_mapping_and_bounds_sparse_chunks() {
    const OS_PAGE: usize = mnemosyne_core::OS_PAGE_BYTES;
    for raw_offset in [0, OS_PAGE, SEGMENT_SIZE / 2, SEGMENT_SIZE - OS_PAGE] {
        for align in [16, 4096, ALLOC_PAGE_BYTES, SEGMENT_SIZE / 2, SEGMENT_SIZE] {
            for eighths in 1..40 {
                let raw_addr = 64 * SEGMENT_SIZE + raw_offset;
                let size = eighths * SEGMENT_SIZE / 8;
                let Some((start, end)) = advised_range(raw_addr, size, align) else {
                    continue;
                };
                let (mapping_size, _) =
                    derive_large_or_huge_layout(size, align).expect("valid request");
                let user_addr = payload_address(raw_addr, align).expect("no overflow");
                assert!(raw_addr <= start && end <= raw_addr + mapping_size);
                assert!(end - start >= SEGMENT_SIZE);
                assert!(end.is_multiple_of(SEGMENT_SIZE) || end == raw_addr + mapping_size);
                // Every advised chunk the allocator touches is half payload.
                let mut chunk = user_addr & !(SEGMENT_SIZE - 1);
                while chunk < end.min(user_addr + size) {
                    let filled =
                        (user_addr + size).min(chunk + SEGMENT_SIZE) - user_addr.max(chunk);
                    assert!(
                        filled >= HUGE_PAGE_MIN_FILL,
                        "chunk {chunk:#x} holds {filled} payload bytes (size {size}, align {align})"
                    );
                    chunk += SEGMENT_SIZE;
                }
            }
        }
    }
}

#[cfg(all(target_os = "linux", not(miri)))]
#[test]
fn sparse_huge_mappings_receive_no_huge_page_advice() {
    use mnemosyne_backend::{MemoryBackendWrapper, backend_memory_stats};
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");

    for (size, expected_hints) in [(20 * 1024, 0), (SEGMENT_SIZE, 1)] {
        // A cached mapping would skip the fresh path under test.
        unsafe { crate::segment::purge_segment_pool::<MemoryBackendWrapper>() };
        let before = backend_memory_stats();
        let ptr = unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(size, 64, false) };
        assert!(!ptr.is_null());
        let after = backend_memory_stats();
        assert_eq!(after.map_calls, before.map_calls + 1);
        assert_eq!(
            after.hugepage_hint_calls,
            before.hugepage_hint_calls + expected_hints,
            "payload of {size} bytes"
        );
        assert!(unsafe {
            deallocate_large_or_huge::<MemoryBackendWrapper>(ptr, core::ptr::null_mut())
        });
    }
    unsafe { crate::segment::purge_segment_pool::<MemoryBackendWrapper>() };
}

/// A cached mapping serves any payload that fits its real base address, not
/// only one no larger than the payload it was mapped for.
#[test]
fn cached_mapping_is_reused_up_to_its_actual_capacity() {
    use mnemosyne_backend::{MemoryBackendWrapper, backend_memory_stats};
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    let purge = || unsafe { crate::segment::purge_segment_pool::<MemoryBackendWrapper>() };
    let size = 20 * 1024;

    // `true` decommits the slack first, so reuse has to commit it again.
    for decommit_slack in [false, true] {
        purge();
        let first =
            unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(size, 64, decommit_slack) };
        assert!(!first.is_null());
        let segment = unsafe { *(first.cast::<*mut Segment>().sub(1)) };
        let (raw_addr, mapping_size) = unsafe {
            (
                (*segment).raw_alloc_ptr.addr(),
                (*segment).huge_mapping_bytes.get(),
            )
        };
        let capacity = raw_addr + mapping_size - first.addr();
        assert!(capacity >= size);
        assert!(unsafe { huge_segment_holds(segment, capacity, 64) });
        assert!(!unsafe { huge_segment_holds(segment, capacity + 1, 64) });
        assert!(unsafe { deallocate_large_or_huge::<MemoryBackendWrapper>(first, segment) });
        let mapped = backend_memory_stats().map_calls;

        let full =
            unsafe { allocate_large_or_huge::<MemoryBackendWrapper>(capacity, 64, decommit_slack) };
        assert_eq!(full, first, "the cached mapping holds {capacity} bytes");
        assert_eq!(backend_memory_stats().map_calls, mapped);
        // SAFETY: `full` is a live allocation of `capacity` bytes.
        unsafe {
            full.write_bytes(0xA5, capacity);
            assert_eq!(full.add(capacity - 1).read(), 0xA5);
        }
        assert!(unsafe { deallocate_large_or_huge::<MemoryBackendWrapper>(full, segment) });

        // One byte more no longer fits, and the rejected block stays cached.
        let larger = unsafe {
            allocate_large_or_huge::<MemoryBackendWrapper>(capacity + 1, 64, decommit_slack)
        };
        assert!(!larger.is_null() && larger != first);
        assert_eq!(backend_memory_stats().map_calls, mapped + 1);
        assert_eq!(
            MemoryBackendWrapper::global_huge_pool().retained_blocks(),
            1
        );
        assert!(unsafe {
            deallocate_large_or_huge::<MemoryBackendWrapper>(larger, core::ptr::null_mut())
        });
    }
    purge();
}

#[test]
fn huge_allocation_on_node_rejects_invalid_requests() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::MemoryBackendWrapper;
    use mnemosyne_core::constants::MAX_ALLOC_SIZE;

    assert!(
        allocate_large_or_huge_on_node::<MemoryBackendWrapper>(0, 8, None, false).is_none(),
        "zero-size request must fail"
    );
    assert!(
        allocate_large_or_huge_on_node::<MemoryBackendWrapper>(4096, 3, None, false).is_none(),
        "non-power-of-two alignment must fail"
    );
    assert!(
        allocate_large_or_huge_on_node::<MemoryBackendWrapper>(4096, SEGMENT_SIZE * 2, None, false)
            .is_none(),
        "alignment exceeding SEGMENT_SIZE must fail"
    );
    assert!(
        allocate_large_or_huge_on_node::<MemoryBackendWrapper>(MAX_ALLOC_SIZE, 8, None, false)
            .is_none(),
        "request exceeding MAX_ALLOC_SIZE after padding must fail"
    );
}

#[test]
fn huge_allocation_handle_exposes_metadata_zero_fill_and_single_release() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::MemoryBackendWrapper;
    let purge = || unsafe { crate::segment::purge_segment_pool::<MemoryBackendWrapper>() };
    purge();

    let size = 4 * 1024 * 1024;
    let align = 4096;
    let mut alloc = allocate_large_or_huge_on_node::<MemoryBackendWrapper>(size, align, None, true)
        .expect("valid huge allocation should succeed");
    assert_eq!(alloc.len(), size);
    assert!(!alloc.is_empty());
    assert_eq!(alloc.align(), align);
    assert_eq!(alloc.as_non_null().as_ptr(), alloc.as_ptr());
    assert_eq!(alloc.as_ptr().addr() % align, 0);
    // SAFETY: `alloc.as_ptr()` was returned by `allocate_large_or_huge_inner`.
    let back = unsafe { mnemosyne_core::types::huge_back_pointer(alloc.as_ptr()) };
    assert_eq!(alloc.segment_ptr(), back);

    alloc.as_uninit_slice_mut()[0].write(0x5A);
    // SAFETY: byte 0 was just initialized above.
    assert_eq!(unsafe { alloc.as_uninit_slice()[0].assume_init() }, 0x5A);

    let buf = alloc.zero_fill();
    assert_eq!(buf.len(), size);
    assert_eq!(buf[0], 0);
    assert_eq!(buf[size - 1], 0);

    assert!(alloc.release());
    purge();
}

#[test]
fn huge_allocation_on_node_isolates_cached_segments_by_node() {
    let _guard = TEST_LOCK.lock().expect("arena test lock was poisoned");
    use mnemosyne_backend::MemoryBackendWrapper;
    let purge = || unsafe { crate::segment::purge_segment_pool::<MemoryBackendWrapper>() };
    purge();

    let size = 4 * 1024 * 1024;
    let node1 = NumaNodeId::new(1);
    let node2 = NumaNodeId::new(2);

    let alloc1 =
        allocate_large_or_huge_on_node::<MemoryBackendWrapper>(size, 64, Some(node1), false)
            .expect("node1 allocation should succeed");
    assert!(alloc1.is_fresh());
    assert_eq!(alloc1.numa_node(), node1);
    // SAFETY: `segment_ptr()` is live while `alloc1` is held.
    assert_eq!(unsafe { (*alloc1.segment_ptr()).numa_node }, node1);
    let ptr1 = alloc1.as_ptr();
    drop(alloc1);

    let alloc2 =
        allocate_large_or_huge_on_node::<MemoryBackendWrapper>(size, 64, Some(node2), false)
            .expect("node2 allocation should succeed");
    assert!(
        alloc2.is_fresh(),
        "explicit node2 request must not steal node1's cached segment"
    );
    assert_eq!(alloc2.numa_node(), node2);
    assert_ne!(alloc2.as_ptr(), ptr1);

    let alloc1_reuse =
        allocate_large_or_huge_on_node::<MemoryBackendWrapper>(size, 64, Some(node1), false)
            .expect("node1 reuse allocation should succeed");
    assert!(
        !alloc1_reuse.is_fresh(),
        "node1 request should reuse node1's cached segment"
    );
    assert_eq!(alloc1_reuse.as_ptr(), ptr1);
    assert_eq!(alloc1_reuse.numa_node(), node1);

    drop(alloc2);
    drop(alloc1_reuse);
    purge();
}
