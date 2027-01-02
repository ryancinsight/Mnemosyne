//! Unit and integration tests for medium multi-page slabs (64 KiB..=512 KiB).

use super::*;
use crate::{
    thread_alloc, thread_alloc_layout_zeroed, thread_alloc_zeroed_sized, thread_allocator_stats,
    thread_free, thread_realloc, usable_size,
};
use core::alloc::Layout;
use mnemosyne_core::constants::MAX_MEDIUM_RUN_PAGES;
use std::thread;

struct SendPtr(*mut u8);
// SAFETY: test-only transfer of a live block pointer to another thread for freeing.
unsafe impl Send for SendPtr {}

#[test]
fn medium_slab_spans_round_trip_and_reuse_without_overlap() {
    // Sub-page medium request (24 KiB > MAX_SMALL_ALLOC_SIZE=16 KiB) rounds up to 1 page.
    let subpage_req = 24 * 1024;
    // SAFETY: valid non-zero request and alignment.
    let subpage_ptr =
        unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(subpage_req, 16) };
    assert!(!subpage_ptr.is_null());
    assert!(subpage_ptr.addr().is_multiple_of(ALLOC_PAGE_BYTES));
    // SAFETY: `subpage_ptr` is live from this allocator.
    assert_eq!(unsafe { usable_size(subpage_ptr) }, ALLOC_PAGE_BYTES);
    // SAFETY: freed once on its owning thread.
    unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(subpage_ptr) };

    let mut live: std::vec::Vec<(*mut u8, usize)> = std::vec::Vec::new();
    for span in 1..=MAX_MEDIUM_RUN_PAGES {
        let req = span * ALLOC_PAGE_BYTES;
        // SAFETY: valid non-zero request and alignment.
        let ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(req, 16) };
        assert!(!ptr.is_null(), "medium alloc failed for span={span}");
        assert!(
            ptr.addr().is_multiple_of(ALLOC_PAGE_BYTES),
            "medium slab must be ALLOC_PAGE_BYTES-aligned"
        );
        // SAFETY: `ptr` is live from this allocator.
        let usable = unsafe { usable_size(ptr) };
        assert_eq!(usable, req);
        // SAFETY: `ptr` owns `req` writable bytes.
        unsafe { ptr.write_bytes(0x40 + span as u8, req) };
        for &(other, other_len) in &live {
            let a = ptr.addr();
            let b = other.addr();
            assert!(
                a + req <= b || b + other_len <= a,
                "overlapping medium slabs detected"
            );
        }
        live.push((ptr, req));
    }

    for &(ptr, req) in &live {
        // SAFETY: each slab retains its own distinct byte pattern.
        let slice = unsafe { core::slice::from_raw_parts(ptr, req) };
        let expected = 0x40 + (req / ALLOC_PAGE_BYTES) as u8;
        assert!(slice.iter().all(|&b| b == expected));
    }

    let stats_before_free = thread_allocator_stats::<StandardPolicy, MemoryBackendWrapper>();
    for (ptr, _) in live {
        // SAFETY: freed exactly once by its owning thread.
        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(ptr) };
    }

    // Second wave must reuse cached free runs without bumping fresh pages/segments.
    let mut wave2 = std::vec::Vec::new();
    for span in 1..=MAX_MEDIUM_RUN_PAGES {
        let req = span * ALLOC_PAGE_BYTES;
        // SAFETY: valid non-zero request.
        let ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(req, 16) };
        assert!(!ptr.is_null());
        wave2.push(ptr);
    }
    let stats_after_wave2 = thread_allocator_stats::<StandardPolicy, MemoryBackendWrapper>();
    assert_eq!(
        stats_after_wave2.fresh_segments,
        stats_before_free.fresh_segments
    );
    assert_eq!(stats_after_wave2.fresh_pages, stats_before_free.fresh_pages);
    for ptr in wave2 {
        // SAFETY: freed exactly once by its owning thread.
        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(ptr) };
    }
}

#[test]
fn medium_slab_zeroed_clears_reused_dirty_run() {
    let size = 2 * ALLOC_PAGE_BYTES;
    // SAFETY: valid medium slab allocation, dirty write, free, and zeroed realloc.
    unsafe {
        let p = thread_alloc_zeroed_sized::<
            StandardPolicy,
            MemoryBackendWrapper,
            { 2 * ALLOC_PAGE_BYTES },
            64,
        >();
        assert!(!p.is_null());
        assert!(core::slice::from_raw_parts(p, size).iter().all(|&b| b == 0));
        p.write_bytes(0xEE, size);
        thread_free::<StandardPolicy, MemoryBackendWrapper>(p);

        let p2 = thread_alloc_layout_zeroed::<StandardPolicy, MemoryBackendWrapper>(size, 64);
        assert!(!p2.is_null());
        assert!(
            core::slice::from_raw_parts(p2, size)
                .iter()
                .all(|&b| b == 0),
            "reused dirty medium slab must be zeroed"
        );
        thread_free::<StandardPolicy, MemoryBackendWrapper>(p2);
    }
}

#[test]
fn realloc_crosses_small_medium_and_large_boundaries() {
    let small_len = 256;
    let med_len = 3 * ALLOC_PAGE_BYTES;
    let shrunk_len = 2 * ALLOC_PAGE_BYTES;
    let large_len = 16 * ALLOC_PAGE_BYTES;
    let small_layout = Layout::from_size_align(small_len, 16).expect("small layout");
    let med_layout = Layout::from_size_align(med_len, 16).expect("med layout");
    let shrunk_layout = Layout::from_size_align(shrunk_len, 16).expect("shrunk layout");
    let large_layout = Layout::from_size_align(large_len, 16).expect("large layout");

    // SAFETY: all allocations are live and resized sequentially on one thread.
    unsafe {
        let p = thread_alloc::<StandardPolicy, MemoryBackendWrapper>(small_len, 16);
        assert!(!p.is_null());
        for i in 0..small_len {
            p.add(i).write((i & 0xFF) as u8);
        }

        let p = thread_realloc::<StandardPolicy, MemoryBackendWrapper>(p, small_layout, med_len);
        assert!(!p.is_null());
        assert_eq!(usable_size(p), med_len);
        for i in 0..small_len {
            assert_eq!(p.add(i).read(), (i & 0xFF) as u8);
        }
        p.add(med_len - 1).write(0xAB);

        let p = thread_realloc::<StandardPolicy, MemoryBackendWrapper>(p, med_layout, large_len);
        assert!(!p.is_null());
        for i in 0..small_len {
            assert_eq!(p.add(i).read(), (i & 0xFF) as u8);
        }
        assert_eq!(p.add(med_len - 1).read(), 0xAB);

        let p = thread_realloc::<StandardPolicy, MemoryBackendWrapper>(p, large_layout, shrunk_len);
        assert!(!p.is_null());
        for i in 0..small_len {
            assert_eq!(p.add(i).read(), (i & 0xFF) as u8);
        }

        let p = thread_realloc::<StandardPolicy, MemoryBackendWrapper>(p, shrunk_layout, small_len);
        assert!(!p.is_null());
        for i in 0..small_len {
            assert_eq!(p.add(i).read(), (i & 0xFF) as u8);
        }
        thread_free::<StandardPolicy, MemoryBackendWrapper>(p);
    }
}

#[test]
fn medium_slab_cross_thread_free_reclaims_cleanly() {
    let size = 2 * ALLOC_PAGE_BYTES;
    // SAFETY: producer owns `small_guard` and `med`; helper frees only `med`.
    unsafe {
        let small_guard = thread_alloc::<StandardPolicy, MemoryBackendWrapper>(32, 8);
        assert!(!small_guard.is_null());
        small_guard.write_bytes(0x5A, 32);

        let med = thread_alloc::<StandardPolicy, MemoryBackendWrapper>(size, 64);
        assert!(!med.is_null());
        med.write_bytes(0x3C, size);
        let med_addr = med.addr();
        let before = thread_allocator_stats::<StandardPolicy, MemoryBackendWrapper>()
            .cross_thread_reclaimed_blocks;

        let send_med = SendPtr(med);
        thread::spawn(move || {
            let p = send_med;
            thread_free::<StandardPolicy, MemoryBackendWrapper>(p.0);
        })
        .join()
        .expect("helper free thread panicked");

        let reallocated = thread_alloc::<StandardPolicy, MemoryBackendWrapper>(size, 64);
        assert!(!reallocated.is_null());
        assert_eq!(
            reallocated.addr(),
            med_addr,
            "Step 1b must reclaim the remote-freed medium slab before allocating anew"
        );
        let after = thread_allocator_stats::<StandardPolicy, MemoryBackendWrapper>()
            .cross_thread_reclaimed_blocks;
        assert!(
            after > before,
            "cross_thread_reclaimed_blocks must advance (before={before}, after={after})"
        );
        assert!(
            core::slice::from_raw_parts(small_guard, 32)
                .iter()
                .all(|&b| b == 0x5A)
        );

        thread_free::<StandardPolicy, MemoryBackendWrapper>(reallocated);
        thread_free::<StandardPolicy, MemoryBackendWrapper>(small_guard);
    }
}

#[test]
fn orphaned_medium_slab_survives_adoption_without_tail_corruption() {
    use mnemosyne_backend::DefaultBackend;
    use mnemosyne_core::size_class::size_to_class;
    use mnemosyne_core::types::{Block, Page, Segment, locate_page, locate_segment};

    let _lock = crate::local_alloc::TEST_LOCK.acquire();
    let med_size = 3 * ALLOC_PAGE_BYTES;
    // Drain retained free segments so the adopter must adopt the orphaned
    // medium-slab segment rather than pulling an empty cached segment.
    // SAFETY: serialized by `TEST_LOCK`.
    unsafe { mnemosyne_arena::purge_segment_pool::<DefaultBackend>() };

    // SAFETY: standalone producer allocates a 3-page medium slab, fills it with
    // `0x7E`, and drops to place the live segment into `DefaultBackend`'s orphan pool.
    let med = {
        let mut producer = crate::ThreadAllocator::<DefaultBackend>::new();
        let med =
            unsafe { producer.alloc_medium_run::<StandardPolicy, false>(3, core::ptr::null_mut()) };
        assert!(!med.is_null());
        unsafe { med.write_bytes(0x7E, med_size) };
        producer.reclaim_owned_segments();
        med
    };

    let mut adopter = crate::ThreadAllocator::<DefaultBackend>::new();
    let class = size_to_class(64).expect("64-byte class");
    let mut smalls = std::vec::Vec::new();
    for _ in 0..64 {
        // SAFETY: standalone adopter exclusively owned by this test.
        let p = unsafe { adopter.alloc_cold::<StandardPolicy>(class) };
        assert!(!p.is_null());
        unsafe { p.write_bytes(0x11, 64) };
        smalls.push(p);
    }
    assert!(
        adopter.stats().orphan_segments_adopted >= 1,
        "expected fresh adopter allocator to adopt the orphaned medium-slab segment"
    );

    // SAFETY: `med` stayed live across producer teardown and all tail pages belong to it.
    unsafe {
        assert!(
            core::slice::from_raw_parts(med, med_size)
                .iter()
                .all(|&b| b == 0x7E),
            "medium slab contents corrupted across orphan adoption"
        );
        for p in smalls {
            let (seg, idx) = locate_segment(p);
            let pg = locate_page(seg, idx);
            let _ = (*pg).thread_free.push_located_returning_was_empty(
                core::ptr::NonNull::new_unchecked(p.cast::<Block>()),
                seg,
                idx,
                false,
            );
            let _ = Segment::mark_remote_free_page(seg, idx);
        }
        let (med_seg, med_idx) = locate_segment(med);
        let med_pg = Page::page_in_segment(med_seg, med_idx);
        let _ = (*med_pg).thread_free.push_located_returning_was_empty(
            core::ptr::NonNull::new_unchecked(med.cast::<Block>()),
            med_seg,
            med_idx,
            false,
        );
        let _ = Segment::mark_remote_free_page(med_seg, med_idx);
    }
    adopter.reclaim_owned_segments();
}

#[test]
fn hardened_policy_medium_slab_cross_thread_free_reclaims_cleanly() {
    use mnemosyne_core::policy::HardenedPolicy;
    let size = 2 * ALLOC_PAGE_BYTES;
    // SAFETY: producer allocates under HardenedPolicy; helper frees once remotely.
    unsafe {
        let med = thread_alloc::<HardenedPolicy, MemoryBackendWrapper>(size, 64);
        assert!(!med.is_null());
        med.write_bytes(0x4D, size);
        let med_addr = med.addr();
        let before = thread_allocator_stats::<HardenedPolicy, MemoryBackendWrapper>()
            .cross_thread_reclaimed_blocks;

        let send_med = SendPtr(med);
        thread::spawn(move || {
            let p = send_med;
            thread_free::<HardenedPolicy, MemoryBackendWrapper>(p.0);
        })
        .join()
        .expect("hardened helper free thread panicked");

        let reallocated = thread_alloc::<HardenedPolicy, MemoryBackendWrapper>(size, 64);
        assert!(!reallocated.is_null());
        assert_eq!(reallocated.addr(), med_addr);
        let after = thread_allocator_stats::<HardenedPolicy, MemoryBackendWrapper>()
            .cross_thread_reclaimed_blocks;
        assert!(after > before);
        thread_free::<HardenedPolicy, MemoryBackendWrapper>(reallocated);
    }
}
