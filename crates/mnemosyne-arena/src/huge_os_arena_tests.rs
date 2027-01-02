//! Tests for `HugeOsPageArena` and pinned huge-OS-page safety invariants (#522).

extern crate std;

use super::{HUGE_PAGE_1G_BYTES, HugeOsPageArena};
use crate::segment::pool::{BackendPools, HasSegmentPool, private};
use crate::segment::{
    allocate_segment, deallocate_segment, decay_two_tier_segment_pool, purge_segment_pool,
    release_segment_mapping, reset_empty_pages_in_segment, reset_segment_pool,
};
use core::sync::atomic::{AtomicUsize, Ordering};
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::constants::{SEGMENT_ALIGN, SEGMENT_SIZE};
use mnemosyne_core::options::{MnemosyneOptions, get_options, set_options};
use mnemosyne_core::quantity::Byte;
use mnemosyne_core::types::Segment;
use std::alloc::{Layout, alloc, dealloc};
use std::sync::{Mutex, PoisonError};

static OPTIONS_LOCK: Mutex<()> = Mutex::new(());

struct RestoreOptions(MnemosyneOptions);

impl Drop for RestoreOptions {
    fn drop(&mut self) {
        set_options(self.0);
    }
}

struct MockHugeOsPageBackend;

static MOCK_HUGE_POOLS: BackendPools = BackendPools::new();
static MOCK_HUGE_ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static MOCK_GUARD_CALLS: AtomicUsize = AtomicUsize::new(0);
static MOCK_RESET_CALLS: AtomicUsize = AtomicUsize::new(0);
static MOCK_DEALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: test backend allocating aligned zeroed blocks from the global
// allocator so Miri can track provenance and leaks strictly.
unsafe impl MemoryBackend for MockHugeOsPageBackend {
    const SUPPORTS_PAGE_RESET: bool = true;
    const SUPPORTS_ZEROING_RESET: bool = true;
    const SUPPORTS_MAKE_GUARD: bool = true;
    const SUPPORTS_LARGE_OS_PAGES: bool = true;
    const FRESH_MAPPINGS_ZEROED: bool = true;

    unsafe fn allocate(size: usize) -> *mut u8 {
        let Ok(layout) = Layout::from_size_align(size, SEGMENT_ALIGN) else {
            return core::ptr::null_mut();
        };
        // SAFETY: valid layout with size > 0.
        unsafe { alloc(layout) }
    }

    unsafe fn allocate_huge_os_pages(size: usize, _prefer_1gib: bool) -> *mut u8 {
        MOCK_HUGE_ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        let Ok(layout) = Layout::from_size_align(size, SEGMENT_ALIGN) else {
            return core::ptr::null_mut();
        };
        // SAFETY: valid aligned layout.
        let ptr = unsafe { alloc(layout) };
        if !ptr.is_null() {
            // SAFETY: freshly allocated `size` bytes.
            unsafe { core::ptr::write_bytes(ptr, 0, size) };
        }
        ptr
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        MOCK_DEALLOC_BYTES.fetch_add(size, Ordering::Relaxed);
        let Ok(layout) = Layout::from_size_align(size, SEGMENT_ALIGN) else {
            return false;
        };
        // SAFETY: matches `allocate` / `allocate_huge_os_pages`.
        unsafe { dealloc(ptr, layout) };
        true
    }

    unsafe fn make_guard(_ptr: *mut u8, _size: usize) -> bool {
        MOCK_GUARD_CALLS.fetch_add(1, Ordering::Relaxed);
        true
    }

    unsafe fn page_reset(_ptr: *mut u8, _size: usize) -> bool {
        MOCK_RESET_CALLS.fetch_add(1, Ordering::Relaxed);
        true
    }

    unsafe fn page_zero_reset(_ptr: *mut u8, _size: usize) -> bool {
        MOCK_RESET_CALLS.fetch_add(1, Ordering::Relaxed);
        true
    }
}

impl private::Sealed for MockHugeOsPageBackend {}

impl HasSegmentPool for MockHugeOsPageBackend {
    fn pools() -> &'static BackendPools {
        &MOCK_HUGE_POOLS
    }
}

#[test]
fn huge_os_page_arena_carves_disjoint_pinned_segments_and_releases_once() {
    let _guard = OPTIONS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(HUGE_PAGE_1G_BYTES, 1 << 30);
    assert!(HugeOsPageArena::<MockHugeOsPageBackend>::try_reserve(0).is_none());
    assert!(HugeOsPageArena::<MockHugeOsPageBackend>::try_reserve(usize::MAX).is_none());
    assert!(HugeOsPageArena::<MockHugeOsPageBackend>::try_reserve_bytes(4096, false).is_none());

    let before_dealloc = MOCK_DEALLOC_BYTES.load(Ordering::Relaxed);
    {
        let arena =
            HugeOsPageArena::<MockHugeOsPageBackend>::try_reserve_bytes(2 * SEGMENT_SIZE, true)
                .expect("mock arena reserve succeeds");
        assert!(arena.is_pinned_huge_os_page());
        assert!(!arena.allows_purge());
        assert!(!arena.allows_guard_pages());
        assert_eq!(arena.capacity_bytes(), 2 * SEGMENT_SIZE);
        assert_eq!(
            arena
                .capacity_info()
                .expect("capacity fits")
                .try_in_unit::<Byte>()
                .expect("exact bytes"),
            2 * SEGMENT_SIZE
        );
        assert_eq!(arena.remaining_segments(), 2);

        let s1 = arena.carve_segment().expect("first segment");
        let s2 = arena.carve_segment().expect("second segment");
        assert_ne!(s1, s2);
        assert!(arena.carve_segment().is_none());
        assert_eq!(arena.remaining_segments(), 0);

        // SAFETY: carved segments are live until `arena` drops.
        unsafe {
            assert!(Segment::is_pinned_huge_os_page(s1));
            assert!(Segment::is_pinned_huge_os_page(s2));
            assert_eq!(
                reset_empty_pages_in_segment::<MockHugeOsPageBackend>(s1, None, true),
                0
            );
        }
    }
    assert_eq!(
        MOCK_DEALLOC_BYTES.load(Ordering::Relaxed) - before_dealloc,
        2 * SEGMENT_SIZE
    );
}

#[test]
fn pinned_huge_os_page_segments_opt_out_of_guards_purge_and_reset() {
    let _guard = OPTIONS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreOptions(get_options());
    set_options(
        MnemosyneOptions::default()
            .with_allow_large_os_pages(true)
            .with_max_retained_segments(8),
    );
    MOCK_HUGE_ALLOC_CALLS.store(0, Ordering::Relaxed);
    MOCK_GUARD_CALLS.store(0, Ordering::Relaxed);
    MOCK_RESET_CALLS.store(0, Ordering::Relaxed);

    // SAFETY: mock backend tracks allocations and we release cleanly below.
    unsafe {
        let seg = allocate_segment::<MockHugeOsPageBackend>().expect("pinned segment");
        assert_eq!(MOCK_HUGE_ALLOC_CALLS.load(Ordering::Relaxed), 1);
        assert!(Segment::is_pinned_huge_os_page(seg));
        assert_eq!(
            MOCK_GUARD_CALLS.load(Ordering::Relaxed),
            0,
            "pinned huge OS page segment must never install guard pages"
        );
        assert_eq!(
            reset_empty_pages_in_segment::<MockHugeOsPageBackend>(seg, None, true),
            0
        );

        deallocate_segment::<MockHugeOsPageBackend>(seg);
        let pool = MockHugeOsPageBackend::global_segment_pool();
        assert_eq!(pool.retained_count(), 1);

        purge_segment_pool::<MockHugeOsPageBackend>();
        reset_segment_pool::<MockHugeOsPageBackend>();
        let reclaimed = decay_two_tier_segment_pool::<MockHugeOsPageBackend>(0);
        assert_eq!(reclaimed, 0);
        assert_eq!(
            MOCK_RESET_CALLS.load(Ordering::Relaxed),
            0,
            "pinned huge OS page segment must never be reset"
        );
        assert_eq!(
            pool.retained_count(),
            1,
            "pinned huge OS page segment must opt out of purging"
        );

        let popped = pool.pop().expect("pinned segment remained in pool");
        let _released = release_segment_mapping::<MockHugeOsPageBackend>(popped);
        assert_eq!(pool.retained_count(), 0);
    }
}

#[test]
fn real_backend_gracefully_falls_back_when_huge_os_pages_unavailable() {
    let _guard = OPTIONS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreOptions(get_options());
    set_options(
        MnemosyneOptions::default()
            .with_allow_large_os_pages(true)
            .with_max_retained_segments(0),
    );

    // 1 GiB arena typically unavailable in unprivileged environments; must not panic.
    let _maybe_arena = HugeOsPageArena::<mnemosyne_backend::MemoryBackendWrapper>::try_reserve(1);

    // Standard segment allocation must still succeed via fallback if MAP_HUGETLB is absent.
    // SAFETY: released immediately below.
    unsafe {
        let seg = allocate_segment::<mnemosyne_backend::MemoryBackendWrapper>()
            .expect("segment allocation must fall back gracefully");
        let _released = release_segment_mapping::<mnemosyne_backend::MemoryBackendWrapper>(seg);
    }
}
