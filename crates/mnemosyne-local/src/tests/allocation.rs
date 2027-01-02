//! Allocation and free routing through the thread-local caches.

use super::*;

#[test]
fn small_alloc_returns_block_aligned_ptr_outside_metadata_page() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    // The small-free classifier in `thread_free` relies on three
    // invariants: `page_index >= 1`, `page_index < PAGES_PER_SEGMENT`,
    // and `(ptr - page_start) % page.block_size == 0`. Verify each one
    // against the live allocation grid that customers actually observe.
    for &(req_size, req_align) in &[(8usize, 8usize), (16, 8), (32, 16), (64, 8), (1024, 8)] {
        let ptr =
            unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(req_size, req_align) };
        assert!(
            !ptr.is_null(),
            "alloc({req_size}, {req_align}) returned null"
        );

        let ptr_val = ptr as usize;
        let segment_addr = ptr_val & !(SEGMENT_SIZE - 1);
        let segment = segment_addr as *mut Segment;
        let page_index = (ptr_val >> PAGE_SHIFT) & (PAGES_PER_SEGMENT - 1);

        assert!(
            page_index >= 1,
            "alloc({req_size}, {req_align}) ptr {ptr:?} landed in metadata Page 0"
        );
        assert!(
            page_index < PAGES_PER_SEGMENT,
            "alloc({req_size}, {req_align}) page_index {page_index} >= PAGES_PER_SEGMENT"
        );
        let page = unsafe { &(*segment).pages[page_index] };
        assert!(
            !page.block_size.is_zero(),
            "alloc({req_size}, {req_align}) targeted an uninitialized page"
        );
        let block_stride = page.block_size.as_usize();
        let offset = ptr_val & (ALLOC_PAGE_BYTES - 1);
        assert_eq!(
            offset % block_stride,
            0,
            "alloc({req_size}, {req_align}) ptr is not aligned to block stride {block_stride} of its size class",
        );

        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(ptr) };
    }
}

#[test]
fn reentrant_current_segment_local_free_defers_to_thread_free_stack() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    let ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(32, 8) };
    assert!(
        !ptr.is_null(),
        "reentrant local-free setup allocation failed"
    );

    let ptr_val = ptr as usize;
    let segment_addr = ptr_val & !(SEGMENT_SIZE - 1);
    let segment = segment_addr as *mut Segment;
    let page_index = (ptr_val >> PAGE_SHIFT) & (PAGES_PER_SEGMENT - 1);
    // While `is_allocating` is true, an outer frame on this thread may hold
    // `&Page`/`&mut Page` or cached `alloc_count`/`free` locals, so re-entrant
    // frees always defer to the atomic `thread_free` stack (matching
    // `RawHeap::free_owned`).
    let page = unsafe { &raw mut (*segment).pages[page_index] };

    assert_eq!(unsafe { (*page).alloc_count }, 1);
    assert!(
        unsafe { (*page).thread_free.is_empty() },
        "thread_free list should start empty before reentrant free"
    );

    MemoryBackendWrapper::with_allocator(|_| {
        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(ptr) };
    });

    assert_eq!(unsafe { (*page).alloc_count }, 1);
    assert!(
        !unsafe { (*page).thread_free.is_empty() },
        "reentrant local free must enqueue into page-local thread_free"
    );
    assert_eq!(unsafe { (*page).free }.map(NonNull::as_ptr), None);
}

#[test]
fn current_segment_free_keeps_occupancy_mask_conservative() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    let ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(32, 8) };
    assert!(!ptr.is_null(), "current-segment mask allocation failed");

    let ptr_val = ptr as usize;
    let segment_addr = ptr_val & !(SEGMENT_SIZE - 1);
    let segment = segment_addr as *mut Segment;
    let page_index = (ptr_val >> PAGE_SHIFT) & (PAGES_PER_SEGMENT - 1);
    let mask = 1u32 << page_index;

    assert!(
        unsafe { Segment::is_current(segment) },
        "test allocation must come from the current slicing segment"
    );
    assert_ne!(
        unsafe { (*segment).page_occupied_mask } & mask,
        0,
        "allocation must mark the owning page occupied"
    );

    unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(ptr) };

    assert_eq!(unsafe { (*segment).pages[page_index].alloc_count }, 0);
    assert_ne!(
        unsafe { (*segment).page_occupied_mask } & mask,
        0,
        "current-segment free keeps a conservative mask bit for hot reuse"
    );
}

#[test]
fn thread_alloc_cold_charges_one_defrag_operation_per_page_refill() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();

    let worker = std::thread::spawn(|| {
        let before = MemoryBackendWrapper::with_allocator(|alloc| {
            assert_eq!(
                alloc.page_refills, 0,
                "fresh worker allocator should start with no page refills"
            );
            alloc.defrag_counter
        })
        .expect("fresh worker allocator slot must initialize");

        let ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(8192, 8) };
        assert!(!ptr.is_null(), "8192-byte allocation failed");

        let after = MemoryBackendWrapper::with_allocator(|alloc| {
            (alloc.defrag_counter, alloc.page_refills)
        })
        .expect("worker allocator slot must remain accessible");

        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(ptr) };

        (before, after.0, after.1)
    });

    let (before, after, refills) = worker
        .join()
        .expect("defrag accounting worker thread panicked");
    assert_eq!(refills, 1, "single cold allocation should refill one page");
    assert_eq!(
        after,
        before + 1,
        "single page refill should charge exactly one defrag operation"
    );
}

#[test]
fn hardened_policy_round_trip_alloc_free() {
    use mnemosyne_core::policy::HardenedPolicy;

    let _guard = crate::local_alloc::TEST_LOCK.acquire();

    let ptr = unsafe { thread_alloc::<HardenedPolicy, MemoryBackendWrapper>(32, 8) };
    assert!(!ptr.is_null(), "HardenedPolicy small allocation failed");

    // Verify that the memory is zero-initialized (since HardenedPolicy inherits from SecurePolicy, which zero-initializes)
    let slice = unsafe { core::slice::from_raw_parts(ptr, 32) };
    for &byte in slice {
        assert_eq!(
            byte, 0,
            "HardenedPolicy allocation was not zero-initialized"
        );
    }

    // Verify that we can write to it
    unsafe {
        core::ptr::write_bytes(ptr, 0x42, 32);
    }

    // Free the pointer
    unsafe {
        thread_free::<HardenedPolicy, MemoryBackendWrapper>(ptr);
    }
}

#[test]
fn test_dealloc_path() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    let ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(1024, 8) };
    assert!(!ptr.is_null());
    unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(ptr) };
}

#[test]
fn bin_stats_dealloc_matches_page_size_class_under_standard_and_hardened() {
    use mnemosyne_core::policy::HardenedPolicy;
    use mnemosyne_core::size_class::size_to_class_nonzero;

    let _guard = crate::local_alloc::TEST_LOCK.acquire();

    // Uses 10240 (8-16 KiB band) instead of 1024 to avoid colliding with
    // `test_dealloc_path` under multi-threaded libtest runs.
    let sizes = [16usize, 64, 256, 10240];
    let baselines: [_; 4] = core::array::from_fn(|i| {
        let class = size_to_class_nonzero(sizes[i]).expect("small size maps to a class");
        (
            class,
            crate::bin_stats::bin_snapshot(class).expect("class snapshot exists"),
        )
    });

    for &size in &sizes {
        let std_ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(size, 8) };
        let hard_ptr = unsafe { thread_alloc::<HardenedPolicy, MemoryBackendWrapper>(size, 8) };
        assert!(!std_ptr.is_null() && !hard_ptr.is_null());
        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(std_ptr) };
        unsafe { thread_free::<HardenedPolicy, MemoryBackendWrapper>(hard_ptr) };
    }
    crate::bin_stats::flush_tls_stats();

    for (class, before) in baselines {
        let after = crate::bin_stats::bin_snapshot(class).expect("class snapshot exists");
        let delta = after.saturating_delta(&before);
        assert_eq!(delta.alloc_count, 2, "class {class} alloc delta");
        assert_eq!(delta.dealloc_count, 2, "class {class} dealloc delta");
    }
}

#[test]
fn in_place_small_free_and_realloc_under_standard_and_hardened() {
    use core::alloc::Layout;
    use mnemosyne_core::policy::{HardenedPolicy, SecurePolicy};

    let _guard = crate::local_alloc::TEST_LOCK.acquire();

    // Keeps `anchor` live (`alloc_count > 1`) and pre-frees `seed` so
    // `page_free.is_some()` holds even on a fresh unrandomized page, ensuring
    // both `realloc.rs` and `classified.rs` hit `commit_in_place_free`.
    fn exercise<
        P: mnemosyne_core::policy::AllocPolicy
            + crate::selector_traits::PolicySlotSelection<MemoryBackendWrapper>,
    >() {
        let anchor = unsafe { thread_alloc::<P, MemoryBackendWrapper>(32, 8) };
        let target = unsafe { thread_alloc::<P, MemoryBackendWrapper>(32, 8) };
        let seed = unsafe { thread_alloc::<P, MemoryBackendWrapper>(32, 8) };
        assert!(!anchor.is_null() && !target.is_null() && !seed.is_null());
        unsafe { thread_free::<P, MemoryBackendWrapper>(seed) };
        unsafe { core::ptr::write_bytes(target, 0xA5, 32) };

        let layout = Layout::from_size_align(32, 8).expect("valid layout");
        let grown = unsafe { thread_realloc::<P, MemoryBackendWrapper>(target, layout, 128) };
        assert!(!grown.is_null());
        let prefix = unsafe { core::slice::from_raw_parts(grown, 32) };
        assert!(prefix.iter().all(|&b| b == 0xA5));

        let spare = unsafe { thread_alloc::<P, MemoryBackendWrapper>(32, 8) };
        assert!(!spare.is_null());
        unsafe { thread_free::<P, MemoryBackendWrapper>(spare) };
        unsafe { thread_free::<P, MemoryBackendWrapper>(grown) };
        unsafe { thread_free::<P, MemoryBackendWrapper>(anchor) };
    }

    exercise::<StandardPolicy>();
    exercise::<SecurePolicy>();
    exercise::<HardenedPolicy>();
}

/// Regression test for #503 (criterion a): exhausting `secondary_free` on a
/// `SecurePolicy` page (`RANDOMIZE_ALLOCATION = true`,
/// `ENABLE_FREE_LIST_ENCRYPTION = false`) must NOT degrade it to deterministic
/// LIFO; subsequent local frees must re-populate `secondary_free`, and remote
/// cross-thread reclaims must split across both `free` and `secondary_free`.
#[test]
fn secure_policy_repopulates_secondary_free_and_splits_remote_reclaims_past_exhaustion() {
    use mnemosyne_core::policy::SecurePolicy;
    use mnemosyne_core::types::{Segment, locate_page, locate_segment};

    let _guard = crate::local_alloc::TEST_LOCK.acquire();

    // 4096-byte small class => 16 blocks per 64 KiB page (fast under Miri).
    const SIZE: usize = 4096;
    const ALIGN: usize = 16;

    // Allocate the first block to locate the `SecurePolicy` page.
    let first = unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SIZE, ALIGN) };
    assert!(!first.is_null());
    let (segment, page_index) = unsafe { locate_segment(first) };
    let page = unsafe { locate_page(segment, page_index) };
    assert!(
        unsafe { !Segment::free_list_encrypted(segment) },
        "SecurePolicy segment must remain unencrypted"
    );
    assert!(
        unsafe { Segment::page_randomized(segment, page_index) },
        "SecurePolicy page must record page_randomized = true"
    );

    // Drain every remaining block on this page so both `free` and
    // `secondary_free` reach `None` (past initial `secondary_free` exhaustion).
    let max_blocks = unsafe { (*page).max_blocks() };
    let mut ptrs = std::vec::Vec::with_capacity(max_blocks);
    ptrs.push(first);
    while unsafe { (*page).free.is_some() || (*page).secondary_free.is_some() } {
        let p = unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SIZE, ALIGN) };
        assert!(!p.is_null());
        ptrs.push(p);
    }
    assert!(unsafe { (*page).free.is_none() && (*page).secondary_free.is_none() });
    assert!(ptrs.len() >= 6, "need enough blocks on page for split test");

    // 1. Local frees past initial `secondary_free` exhaustion must re-populate
    //    `secondary_free` as well as `free`.
    let mut local_freed = std::vec::Vec::new();
    for _ in 0..4 {
        let p = ptrs.pop().expect("block available");
        unsafe { thread_free::<SecurePolicy, MemoryBackendWrapper>(p) };
        local_freed.push(p);
    }
    assert!(
        unsafe { (*page).secondary_free.is_some() },
        "SecurePolicy local frees past secondary_free exhaustion must re-populate secondary_free"
    );
    assert!(
        unsafe { (*page).free.is_some() },
        "SecurePolicy local frees must populate both free and secondary_free"
    );

    // Re-allocate those 4 blocks so both `free` and `secondary_free` are empty again.
    for _ in 0..local_freed.len() {
        let p = unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SIZE, ALIGN) };
        assert!(!p.is_null());
        ptrs.push(p);
    }
    assert!(unsafe { (*page).free.is_none() && (*page).secondary_free.is_none() });

    // 2. Remote cross-thread frees reclaimed on the next allocation must split
    //    across both `free` and `secondary_free`.
    struct SendPtr(*mut u8);
    // SAFETY: ownership of the allocated block transfers exclusively to the
    // worker thread for cross-thread deallocation while preserving provenance.
    unsafe impl Send for SendPtr {}

    let mut remote_batch = std::vec::Vec::new();
    for _ in 0..4 {
        let p = ptrs.pop().expect("block available");
        remote_batch.push(SendPtr(p));
    }
    std::thread::spawn(move || {
        for ptr in remote_batch {
            unsafe { thread_free::<SecurePolicy, MemoryBackendWrapper>(ptr.0) };
        }
    })
    .join()
    .expect("remote free thread panicked");

    // One allocation triggers `try_reclaim_and_allocate` on `page`, draining
    // the 4 remote frees (2 into `free`, 2 into `secondary_free`) and popping 1.
    let reclaimed = unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SIZE, ALIGN) };
    assert!(!reclaimed.is_null());
    ptrs.push(reclaimed);
    assert!(
        unsafe { (*page).secondary_free.is_some() && (*page).free.is_some() },
        "SecurePolicy remote reclaim must split across both free and secondary_free"
    );

    // Clean up all live blocks.
    for p in ptrs {
        unsafe { thread_free::<SecurePolicy, MemoryBackendWrapper>(p) };
    }
}

/// Regression test for #503 (criterion b): interleaving `StandardPolicy` and
/// `SecurePolicy` on the same thread must use isolated TLS slots, keep
/// `StandardPolicy` unrandomized, never strip randomization from `SecurePolicy`
/// pages, and never leak blocks (including cross-policy frees).
#[test]
fn interleaving_standard_and_secure_on_same_thread_preserves_isolation_and_randomization() {
    use crate::LocalAllocatorSelector;
    use mnemosyne_core::policy::SecurePolicy;
    use mnemosyne_core::types::{Segment, locate_page, locate_segment};

    let _guard = crate::local_alloc::TEST_LOCK.acquire();

    let std_slot =
        <MemoryBackendWrapper as LocalAllocatorSelector<MemoryBackendWrapper>>::get_allocator_ptr_for_policy::<StandardPolicy>();
    let sec_slot =
        <MemoryBackendWrapper as LocalAllocatorSelector<MemoryBackendWrapper>>::get_allocator_ptr_for_policy::<SecurePolicy>();
    assert_ne!(
        std_slot, sec_slot,
        "StandardPolicy and SecurePolicy must occupy distinct TLS slots"
    );

    const SIZE: usize = 4096;
    const ALIGN: usize = 16;

    let mut std_ptrs = std::vec::Vec::new();
    let mut sec_ptrs = std::vec::Vec::new();
    for _ in 0..8 {
        let sp = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(SIZE, ALIGN) };
        let cp = unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SIZE, ALIGN) };
        assert!(!sp.is_null() && !cp.is_null());
        std_ptrs.push(sp);
        sec_ptrs.push(cp);
    }

    let (std_seg, std_idx) = unsafe { locate_segment(std_ptrs[0]) };
    let std_page = unsafe { locate_page(std_seg, std_idx) };
    let (sec_seg, sec_idx) = unsafe { locate_segment(sec_ptrs[0]) };
    let sec_page = unsafe { locate_page(sec_seg, sec_idx) };

    assert_ne!(
        std_page, sec_page,
        "StandardPolicy and SecurePolicy must not share active pages"
    );
    assert!(unsafe { !Segment::page_randomized(std_seg, std_idx) });
    assert!(unsafe { Segment::page_randomized(sec_seg, sec_idx) });

    // Exhaust the rest of `sec_page` so `secondary_free` drains to `None`.
    while unsafe { (*sec_page).free.is_some() || (*sec_page).secondary_free.is_some() } {
        let cp = unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SIZE, ALIGN) };
        assert!(!cp.is_null());
        sec_ptrs.push(cp);
    }

    // Cross-policy frees on the same thread must neither corrupt nor strip
    // randomization from `sec_page`.
    let cross_sec_a = sec_ptrs.pop().expect("sec block");
    let cross_sec_b = sec_ptrs.pop().expect("sec block");
    let cross_sec_c = sec_ptrs.pop().expect("sec block");
    let cross_sec_d = sec_ptrs.pop().expect("sec block");
    let cross_std = std_ptrs.pop().expect("std block");
    unsafe {
        thread_free::<StandardPolicy, MemoryBackendWrapper>(cross_sec_a);
        thread_free::<StandardPolicy, MemoryBackendWrapper>(cross_sec_b);
        thread_free::<StandardPolicy, MemoryBackendWrapper>(cross_sec_c);
        thread_free::<StandardPolicy, MemoryBackendWrapper>(cross_sec_d);
        thread_free::<SecurePolicy, MemoryBackendWrapper>(cross_std);
    }

    // Next SecurePolicy alloc reclaims the cross-policy frees and must still
    // keep `sec_page` randomized (`secondary_free` populated).
    let reclaimed_sec = unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SIZE, ALIGN) };
    assert!(!reclaimed_sec.is_null());
    sec_ptrs.push(reclaimed_sec);
    assert!(unsafe { Segment::page_randomized(sec_seg, sec_idx) });
    assert!(
        unsafe { (*sec_page).secondary_free.is_some() },
        "interleaved StandardPolicy frees must not strip randomization from SecurePolicy page"
    );
    assert!(
        unsafe {
            !Segment::page_randomized(std_seg, std_idx) && (*std_page).secondary_free.is_none()
        },
        "StandardPolicy page must remain unrandomized"
    );

    // Free everything cleanly.
    for p in std_ptrs {
        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(p) };
    }
    for p in sec_ptrs {
        unsafe { thread_free::<SecurePolicy, MemoryBackendWrapper>(p) };
    }
}

/// Regression test for #503 orphan-adoption + realloc: when a `StandardPolicy`
/// thread adopts an unencrypted orphan segment created by `SecurePolicy`, the
/// adopted page must retain `Segment::page_randomized == true`, while growing a
/// block from that adopted page via `thread_realloc::<StandardPolicy>` must
/// carve the destination size-class page under `StandardPolicy` (unrandomized)
/// rather than polluting `StandardPolicy`'s TLS slot with a randomized page.
#[test]
fn standard_adopting_secure_orphan_preserves_page_randomization_without_polluting_realloc() {
    use core::alloc::Layout;
    use mnemosyne_arena::HasSegmentPool;
    use mnemosyne_core::policy::SecurePolicy;
    use mnemosyne_core::types::{Segment, locate_page, locate_segment};

    let _guard = crate::local_alloc::TEST_LOCK.acquire();

    // Clear retained free segments so a fresh `StandardPolicy` thread adopts
    // the unencrypted orphan segment produced by the `SecurePolicy` thread.
    // SAFETY: `TEST_LOCK` serializes pool manipulation across tests.
    unsafe {
        mnemosyne_arena::purge_segment_pool::<MemoryBackendWrapper>();
        while let Some(seg) = <MemoryBackendWrapper as HasSegmentPool>::global_orphan_pool().pop() {
            // Re-push live orphans from earlier tests only if occupied; drain empty ones.
            if (*seg).page_occupied_mask == 0 {
                mnemosyne_arena::deallocate_segment::<MemoryBackendWrapper>(seg);
            } else {
                // Keep test hermetic by not disturbing unrelated live orphans.
                <MemoryBackendWrapper as HasSegmentPool>::global_orphan_pool().push_unbounded(seg);
                break;
            }
        }
    }

    const SMALL_SIZE: usize = 4096;
    const GROW_SIZE: usize = 8192;
    const ALIGN: usize = 16;

    struct SendPtr(*mut u8);
    // SAFETY: exclusive ownership of allocated blocks transfers across threads.
    unsafe impl Send for SendPtr {}

    // 1. `SecurePolicy` thread allocates and drains a randomized page, then
    //    exits with live blocks so its segment is pushed to the top of the
    //    unencrypted orphan pool.
    let (sec_seg_addr, sec_page_idx, sec_ptrs) = std::thread::spawn(|| {
        let first =
            unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SMALL_SIZE, ALIGN) };
        assert!(!first.is_null());
        let (seg, page_idx) = unsafe { locate_segment(first) };
        let page = unsafe { locate_page(seg, page_idx) };
        assert!(unsafe { Segment::page_randomized(seg, page_idx) });
        let mut ptrs = std::vec::Vec::new();
        ptrs.push(SendPtr(first));
        while unsafe { (*page).free.is_some() || (*page).secondary_free.is_some() } {
            let p =
                unsafe { thread_alloc::<SecurePolicy, MemoryBackendWrapper>(SMALL_SIZE, ALIGN) };
            assert!(!p.is_null());
            ptrs.push(SendPtr(p));
        }
        (seg as usize, page_idx, ptrs)
    })
    .join()
    .expect("SecurePolicy producer thread panicked");

    // 2. A fresh `StandardPolicy` thread adopts that unencrypted orphan segment.
    std::thread::spawn(move || {
        // Purge free segments right before adoption so the orphan is popped first.
        unsafe { mnemosyne_arena::purge_segment_pool::<MemoryBackendWrapper>() };

        // Trigger segment acquisition under `StandardPolicy` in an unused size
        // class (2048) or `SMALL_SIZE` so `sec_seg` is adopted into this thread's
        // `StandardPolicy` TLS slot.
        let trigger = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(2048, ALIGN) };
        assert!(!trigger.is_null());
        let (adopted_seg, trigger_page_idx) = unsafe { locate_segment(trigger) };
        assert_eq!(
            adopted_seg as usize, sec_seg_addr,
            "fresh StandardPolicy thread must adopt the SecurePolicy orphan segment"
        );
        // Newly carved page on the adopted segment must be unrandomized.
        assert!(
            unsafe { !Segment::page_randomized(adopted_seg, trigger_page_idx) },
            "new page carved by StandardPolicy on adopted segment must be unrandomized"
        );
        // Adopted `SecurePolicy` page must remain randomized.
        assert!(
            unsafe { Segment::page_randomized(adopted_seg, sec_page_idx) },
            "adopted SecurePolicy page must retain page_randomized = true"
        );

        let mut sec_ptrs = sec_ptrs;
        let to_grow = sec_ptrs.pop().expect("live block on adopted page");

        // 3. Reallocating a block from the adopted randomized page into a new
        //    size class (`GROW_SIZE`) under `StandardPolicy` must allocate the
        //    new page under `StandardPolicy` (`page_randomized == false`), NOT
        //    pollute `StandardPolicy`'s TLS slot with a `SecurePolicy` page!
        let old_layout = Layout::from_size_align(SMALL_SIZE, ALIGN).expect("valid layout");
        let grown = unsafe {
            crate::thread_realloc::<StandardPolicy, MemoryBackendWrapper>(
                to_grow.0, old_layout, GROW_SIZE,
            )
        };
        assert!(!grown.is_null());
        let (grown_seg, grown_idx) = unsafe { locate_segment(grown) };
        let grown_page = unsafe { locate_page(grown_seg, grown_idx) };
        assert!(
            unsafe { !Segment::page_randomized(grown_seg, grown_idx) },
            "StandardPolicy realloc from an adopted SecurePolicy orphan page must NOT carve a randomized destination page"
        );
        assert!(
            unsafe { (*grown_page).secondary_free.is_none() },
            "StandardPolicy destination page must not populate secondary_free"
        );

        // 4. Freeing additional blocks back to the adopted page still preserves
        //    its randomization and re-populates `secondary_free`.
        let sec_page = unsafe { locate_page(adopted_seg, sec_page_idx) };
        for _ in 0..4 {
            let p = sec_ptrs.pop().expect("adopted block");
            unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(p.0) };
        }
        assert!(
            unsafe { Segment::page_randomized(adopted_seg, sec_page_idx) },
            "adopted page must retain page_randomized after StandardPolicy frees"
        );
        assert!(
            unsafe { (*sec_page).secondary_free.is_some() },
            "adopted randomized page must continue populating secondary_free"
        );

        // Clean up all live blocks.
        unsafe {
            thread_free::<StandardPolicy, MemoryBackendWrapper>(grown);
            thread_free::<StandardPolicy, MemoryBackendWrapper>(trigger);
        }
        for p in sec_ptrs {
            unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(p.0) };
        }
    })
    .join()
    .expect("StandardPolicy adopter thread panicked");
}
