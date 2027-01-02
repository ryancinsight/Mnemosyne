//! Unit tests for `ReservationArena` and `GlobalReservationArena`.

use crate::{
    DEFAULT_RESERVATION_SLOTS, HasSegmentPool, MAX_RESERVATION_SLOTS, ReservationArena,
    allocate_segment, deallocate_segment, purge_segment_pool_counted,
};
use mnemosyne_core::constants::{SEGMENT_ALIGN, SEGMENT_SIZE};
use mnemosyne_core::options::{load_use_reservation_arena, store_use_reservation_arena};
use mnemosyne_core::types::Segment;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use themis::NumaNodeId;

// Minimal standalone test backend wrapping the host `std` allocator so tests
// inside `mnemosyne-arena` do not introduce a cyclic dep on `mnemosyne-backend`.
struct ArenaTestBackend;

static TEST_POOLS: crate::segment::pool::BackendPools = crate::segment::pool::BackendPools::new();
static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

#[cfg(all(unix, not(miri)))]
fn unix_mmap_alloc(size: usize) -> *mut u8 {
    unsafe extern "C" {
        fn mmap(
            addr: *mut core::ffi::c_void,
            length: usize,
            prot: core::ffi::c_int,
            flags: core::ffi::c_int,
            fd: core::ffi::c_int,
            offset: isize,
        ) -> *mut core::ffi::c_void;
    }
    const PROT_READ: core::ffi::c_int = 0x1;
    const PROT_WRITE: core::ffi::c_int = 0x2;
    const MAP_PRIVATE: core::ffi::c_int = 0x02;
    #[cfg(any(target_os = "macos", target_os = "freebsd"))]
    const MAP_ANON: core::ffi::c_int = 0x1000;
    #[cfg(not(any(target_os = "macos", target_os = "freebsd")))]
    const MAP_ANON: core::ffi::c_int = 0x20;
    // SAFETY: anonymous private read-write mapping request.
    let ptr = unsafe {
        mmap(
            core::ptr::null_mut(),
            size,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANON,
            -1,
            0,
        )
    };
    if ptr == usize::MAX as *mut core::ffi::c_void {
        core::ptr::null_mut()
    } else {
        ptr.cast::<u8>()
    }
}

#[cfg(all(unix, not(miri)))]
fn unix_mmap_free(ptr: *mut u8, size: usize) -> bool {
    unsafe extern "C" {
        fn munmap(addr: *mut core::ffi::c_void, length: usize) -> core::ffi::c_int;
    }
    // SAFETY: caller passes an exact `(ptr, size)` returned by `mmap`.
    unsafe { munmap(ptr.cast::<core::ffi::c_void>(), size) == 0 }
}

// SAFETY: allocates zeroed memory backed by `mmap` on Unix (or global alloc on
// non-Unix/Miri) with valid `deallocate` symmetry.
unsafe impl mnemosyne_core::MemoryBackend for ArenaTestBackend {
    const SUPPORTS_PAGE_RESET: bool = true;
    const SUPPORTS_RESERVATION_ARENA: bool = !cfg!(miri);
    const FRESH_MAPPINGS_ZEROED: bool = true;

    unsafe fn allocate(size: usize) -> *mut u8 {
        if size == 0 {
            return core::ptr::null_mut();
        }
        #[cfg(all(unix, not(miri)))]
        {
            unix_mmap_alloc(size)
        }
        #[cfg(any(not(unix), miri))]
        {
            let Ok(layout) = core::alloc::Layout::from_size_align(size, 4096) else {
                return core::ptr::null_mut();
            };
            // SAFETY: non-zero valid layout.
            unsafe { alloc::alloc::alloc_zeroed(layout) }
        }
    }

    unsafe fn allocate_unadvised(size: usize) -> *mut u8 {
        // SAFETY: delegated to `Self::allocate`.
        unsafe { Self::allocate(size) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        if ptr.is_null() || size == 0 {
            return false;
        }
        #[cfg(all(unix, not(miri)))]
        {
            unix_mmap_free(ptr, size)
        }
        #[cfg(any(not(unix), miri))]
        {
            let Ok(layout) = core::alloc::Layout::from_size_align(size, 4096) else {
                return false;
            };
            // SAFETY: matches `allocate` layout.
            unsafe { alloc::alloc::dealloc(ptr, layout) };
            true
        }
    }

    unsafe fn page_reset(ptr: *mut u8, size: usize) -> bool {
        !ptr.is_null() && size > 0
    }
}

impl crate::segment::pool::private::Sealed for ArenaTestBackend {}

impl HasSegmentPool for ArenaTestBackend {
    #[inline(always)]
    fn pools() -> &'static crate::segment::pool::BackendPools {
        &TEST_POOLS
    }
}

struct SendSeg(*mut Segment);
// SAFETY: test-only transfer of exclusive segment slot ownership across threads.
unsafe impl Send for SendSeg {}

struct RestoreReservationArena(bool);

impl RestoreReservationArena {
    fn set(enabled: bool) -> Self {
        let prev = load_use_reservation_arena();
        store_use_reservation_arena(enabled);
        Self(prev)
    }
}

impl Drop for RestoreReservationArena {
    fn drop(&mut self) {
        store_use_reservation_arena(self.0);
    }
}

#[test]
fn rejects_invalid_slot_counts() {
    assert!(ReservationArena::<ArenaTestBackend>::try_new(0).is_none());
    assert!(ReservationArena::<ArenaTestBackend>::try_new(MAX_RESERVATION_SLOTS + 1).is_none());
}

#[test]
fn acquires_disjoint_aligned_slots_and_resets_on_release() {
    let slots = 4;
    let arena =
        ReservationArena::<ArenaTestBackend>::try_new(slots).expect("reservation arena creation");
    assert_eq!(arena.slot_count(), slots);
    assert_eq!(arena.free_count(), slots);
    assert_eq!(arena.in_use_count(), 0);
    assert_eq!(arena.reserved_bytes(), (slots + 1) * SEGMENT_SIZE);
    assert!(arena.aligned_base().is_multiple_of(SEGMENT_ALIGN));

    let node = NumaNodeId::new(0);
    let mut addrs = BTreeSet::new();
    let mut segs = std::vec::Vec::with_capacity(slots);
    for _ in 0..slots {
        let seg = arena.try_acquire_segment(node).expect("slot available");
        assert!(seg.addr().is_multiple_of(SEGMENT_ALIGN));
        assert!(addrs.insert(seg.addr()), "duplicate segment address");
        // SAFETY: `seg` is freshly initialized and exclusively owned.
        unsafe {
            assert_eq!(Segment::arena_chunk_slot(seg), 0);
            assert_eq!(
                (*seg).page_zeroed_mask,
                !1_u32,
                "fresh slot must carry zeroed mask"
            );
        }
        segs.push(seg);
    }
    assert_eq!(arena.free_count(), 0);
    assert_eq!(arena.in_use_count(), slots);
    assert!(arena.try_acquire_segment(node).is_none());

    // Foreign pointer must be rejected cleanly.
    let mut foreign = core::mem::MaybeUninit::<Segment>::zeroed();
    // SAFETY: pointer is rejected before dereference because it lies outside the arena.
    assert!(!unsafe { arena.release_segment(foreign.as_mut_ptr(), false) });

    // Release first two without reset and last two with reset.
    // SAFETY: each slot originated from `arena` and is exclusively owned.
    unsafe {
        assert!(arena.release_segment(segs[0], false));
        assert!(arena.release_segment(segs[1], false));
        assert!(arena.release_segment(segs[2], true));
        assert!(arena.release_segment(segs[3], true));
    }
    assert_eq!(arena.free_count(), slots);
    assert_eq!(arena.in_use_count(), 0);
    assert_eq!(arena.reset_count(), 2);

    // `purge_free_segments` resets the remaining two unreset slots.
    // SAFETY: no live references exist to free arena slots.
    let purged = unsafe { arena.purge_free_segments() };
    assert_eq!(purged, 2);
    assert_eq!(arena.reset_count(), slots);

    // Re-acquiring clears reset bits from the arena bitmap.
    let reacquired = arena.try_acquire_segment(node).expect("slot reacquired");
    assert_eq!(arena.reset_count(), slots - 1);
    // SAFETY: exclusively owned slot returned to `arena`.
    assert!(unsafe { arena.release_segment(reacquired, false) });
}

#[test]
fn concurrent_acquire_and_release_across_threads() {
    let arena = Arc::new(
        ReservationArena::<ArenaTestBackend>::try_new(8).expect("concurrent reservation arena"),
    );
    let rounds = if cfg!(miri) { 2 } else { 16 };
    let mut handles = std::vec::Vec::new();
    for _ in 0..4 {
        let arena = Arc::clone(&arena);
        handles.push(thread::spawn(move || {
            let node = NumaNodeId::new(0);
            for _ in 0..rounds {
                let mut held = std::vec::Vec::new();
                while let Some(seg) = arena.try_acquire_segment(node) {
                    assert!(seg.addr().is_multiple_of(SEGMENT_ALIGN));
                    held.push(SendSeg(seg));
                    if held.len() == 2 {
                        break;
                    }
                }
                for s in held {
                    // SAFETY: slot was exclusively acquired from `arena`.
                    assert!(unsafe { arena.release_segment(s.0, false) });
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("worker panicked");
    }
    assert_eq!(arena.free_count(), 8);
    assert_eq!(arena.in_use_count(), 0);
}

#[test]
fn global_reservation_arena_shares_chunk_and_purges_when_empty() {
    if cfg!(any(
        miri,
        feature = "segment-tail-guards",
        feature = "segment-header-guards"
    )) {
        return;
    }
    let _guard = GLOBAL_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _arena = RestoreReservationArena::set(true);
    // SAFETY: guarded by `GLOBAL_LOCK` with no concurrent users of `ArenaTestBackend`.
    let _ = unsafe { purge_segment_pool_counted::<ArenaTestBackend>() };

    // SAFETY: exclusively owned allocations from `ArenaTestBackend`.
    let s1 = unsafe { allocate_segment::<ArenaTestBackend>() }.expect("segment 1");
    let s2 = unsafe { allocate_segment::<ArenaTestBackend>() }.expect("segment 2");
    // SAFETY: initialized segments owned by this test.
    let (slot1, slot2) = unsafe { (Segment::arena_chunk_slot(s1), Segment::arena_chunk_slot(s2)) };
    assert!(
        slot1 > 0,
        "expected segment 1 from global reservation arena"
    );
    assert_eq!(slot1, slot2, "both segments should share one chunk");
    assert_eq!(
        s1.addr().abs_diff(s2.addr()),
        SEGMENT_SIZE,
        "adjacent chunk slots must be contiguous"
    );

    // SAFETY: return both segments to pool/arena.
    unsafe {
        deallocate_segment::<ArenaTestBackend>(s1);
        deallocate_segment::<ArenaTestBackend>(s2);
    }
    // SAFETY: guarded by `GLOBAL_LOCK`; releases the now-empty full chunk.
    let reclaimed = unsafe { purge_segment_pool_counted::<ArenaTestBackend>() };
    let expected = (DEFAULT_RESERVATION_SLOTS + 1) * SEGMENT_SIZE;
    assert_eq!(reclaimed, expected);
}

#[test]
fn decay_two_tier_with_warm_unmaps_empty_chunk_and_retains_warm_chunk() {
    if cfg!(any(
        miri,
        feature = "segment-tail-guards",
        feature = "segment-header-guards"
    )) {
        return;
    }
    let _guard = GLOBAL_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _arena = RestoreReservationArena::set(true);
    // SAFETY: guarded by `GLOBAL_LOCK` with no concurrent users of `ArenaTestBackend`.
    let _ = unsafe { purge_segment_pool_counted::<ArenaTestBackend>() };

    // Allocate enough segments to spill into a second reservation chunk.
    let total = DEFAULT_RESERVATION_SLOTS + 1;
    let mut segs = std::vec::Vec::with_capacity(total);
    for _ in 0..total {
        // SAFETY: exclusively owned allocations from `ArenaTestBackend`.
        segs.push(unsafe { allocate_segment::<ArenaTestBackend>() }.expect("segment"));
    }
    // SAFETY: initialized segments owned by this test.
    let chunk_first = unsafe { Segment::arena_chunk_slot(segs[0]) };
    // SAFETY: initialized segments owned by this test.
    let chunk_last = unsafe { Segment::arena_chunk_slot(segs[total - 1]) };
    assert!(chunk_first > 0 && chunk_last > 0);
    assert_ne!(
        chunk_first, chunk_last,
        "last segment must spill to chunk 2"
    );

    // Push chunk-2 segment first so the LIFO pool retains `segs[0]` (chunk 1)
    // as the single warm segment and evicts chunk 2's sole segment.
    for seg in segs.into_iter().rev() {
        // SAFETY: transfers ownership into `ArenaTestBackend`'s global pool.
        unsafe { ArenaTestBackend::global_segment_pool().push_unbounded(seg) };
    }

    let expected_chunk_bytes = (DEFAULT_RESERVATION_SLOTS + 1) * SEGMENT_SIZE;
    // SAFETY: guarded by `GLOBAL_LOCK`.
    let reclaimed = unsafe { crate::decay_two_tier_segment_pool::<ArenaTestBackend>(1) };
    assert_eq!(ArenaTestBackend::global_segment_pool().retained_count(), 1);
    assert_eq!(
        reclaimed, expected_chunk_bytes,
        "warm decay must unmap the empty second chunk while preserving the warm chunk"
    );

    // SAFETY: drain the final warm segment so chunk 1 is reclaimed cleanly.
    let reclaimed_rest = unsafe { purge_segment_pool_counted::<ArenaTestBackend>() };
    assert_eq!(reclaimed_rest, expected_chunk_bytes);
}
