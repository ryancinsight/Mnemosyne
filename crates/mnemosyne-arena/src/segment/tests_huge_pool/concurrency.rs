//! Concurrency stress tests for the reclamation-safe huge and segment pools.
//!
//! `huge_pool_concurrent_push_pop_conserves_every_segment` hammers the
//! exact-bucket first-fit path, which pops heads until one fits while stashing
//! undersized segments in a private chain and restoring them.
//! `segment_pool_concurrent_push_pop_conserves_every_segment` hammers concurrent
//! pop/push on `NodeSegmentPool`, which protects every head/link observation
//! with its stack's lifetime lock and retains a wrapping mutation tag in the
//! packed head. Both assert the core invariant: under arbitrary interleaving,
//! no cached segment is ever lost or duplicated (and every popped huge block
//! satisfies its size request).

use super::super::pool::{GlobalHugePool, GlobalSegmentPool};
use super::boxed_huge_segment;
use mnemosyne_core::types::Segment;
use std::boxed::Box;
use std::collections::HashSet;
use std::sync::{Arc, Barrier};
use std::thread;
use std::vec::Vec;
use themis::NumaNodeId;

#[test]
fn huge_pool_concurrent_push_pop_conserves_every_segment() {
    const THREADS: usize = 8;
    const SEGMENTS: usize = 12;
    const ITERS: usize = 50_000;
    // Both sizes fall in the same huge bucket - bucket 1 covers `(16 KiB,
    // 32 KiB]` - so a 32 KiB request must scan past the 20 KiB heads and the
    // first-fit restash path runs concurrently across threads.
    const SMALL: usize = 20 * 1024;
    const LARGE: usize = 32 * 1024;
    const NODE: NumaNodeId = NumaNodeId::ZERO;

    let pool = Arc::new(GlobalHugePool::new());

    let mut originals: Vec<*mut Segment> = Vec::with_capacity(SEGMENTS);
    for i in 0..SEGMENTS {
        let size = if i % 2 == 0 { SMALL } else { LARGE };
        let seg = boxed_huge_segment(0x40_000 + i * 0x1_000, size);
        originals.push(seg);
        // SAFETY: `seg` is a freshly-owned huge segment; ownership transfers to
        // the pool. The bucket cap (>= 1024) far exceeds SEGMENTS, so the push
        // cannot be rejected.
        unsafe {
            assert!(
                pool.try_push(seg, NODE),
                "initial try_push must be accepted"
            );
        }
    }

    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);
    for t in 0..THREADS {
        let pool = Arc::clone(&pool);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            // Even threads chase the large class (forcing restash past small
            // heads); odd threads chase the small class (head usually fits).
            let request = if t % 2 == 0 { LARGE } else { SMALL };
            barrier.wait();
            for _ in 0..ITERS {
                // SAFETY: a popped segment is exclusively owned by this thread
                // until it is pushed back within the same iteration.
                if let Some(seg) = unsafe { pool.pop(request, NODE) } {
                    // SAFETY: `seg` is the just-popped, exclusively-owned block.
                    let block_size = unsafe { (*seg).huge_mapping_bytes.get() };
                    assert!(
                        block_size >= request,
                        "pop({request}) returned an undersized block ({block_size})"
                    );
                    // SAFETY: ownership transfers back to the pool; cap is never
                    // reached (at most SEGMENTS blocks ever exist).
                    unsafe {
                        assert!(
                            pool.try_push(seg, NODE),
                            "re-push must be accepted under cap"
                        );
                    }
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("a worker thread panicked");
    }

    // Every worker finishes an iteration having pushed back whatever it popped,
    // so all SEGMENTS are cached again. Drain and assert exact conservation: a
    // SMALL request fits every cached block (both size classes live in bucket
    // 1) and stays within the pop fit cap, which rejects requests more than
    // `HUGE_POP_FIT_CAP x` smaller than a bucket's blocks (so a size-1 drain
    // request would now correctly miss).
    let mut drained: HashSet<*mut Segment> = HashSet::with_capacity(SEGMENTS);
    // SAFETY: draining pops exclusively-owned segments; no other thread runs now.
    while let Some(seg) = unsafe { pool.pop(SMALL, NODE) } {
        assert!(
            drained.insert(seg),
            "segment {seg:?} drained twice - duplication or a cycle in the stack"
        );
        // SAFETY: `seg` is exclusively owned after the pop; a popped block must
        // have a cleared link.
        unsafe {
            assert_eq!(
                (*seg)
                    .next_free_segment
                    .load(core::sync::atomic::Ordering::Relaxed),
                core::ptr::null_mut(),
                "popped segment {seg:?} still has a dangling next link"
            );
        }
    }
    assert_eq!(
        drained.len(),
        SEGMENTS,
        "lost or leaked a cached segment under contention (recovered {})",
        drained.len()
    );
    for seg in &originals {
        assert!(
            drained.contains(seg),
            "original segment {seg:?} was not recovered"
        );
    }

    for seg in originals {
        // SAFETY: each original was created by `Box::into_raw`, drained back out
        // exactly once above, and is freed exactly once here.
        unsafe {
            let _ = Box::from_raw(seg);
        }
    }
}

#[test]
fn segment_pool_concurrent_push_pop_conserves_every_segment() {
    const THREADS: usize = 4;
    const SEGMENTS: usize = 12;
    const ITERS: usize = 20_000;

    let pool = Arc::new(GlobalSegmentPool::new());

    let mut originals: Vec<*mut Segment> = Vec::with_capacity(SEGMENTS);
    for i in 0..SEGMENTS {
        let seg = boxed_huge_segment(0x10_000 + i * 0x1_000, 0);
        originals.push(seg);
        // SAFETY: `seg` is a freshly-owned segment; ownership transfers to the
        // pool. `push_unbounded` applies no cap.
        unsafe {
            pool.push_unbounded(seg);
        }
    }

    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);
    for _ in 0..THREADS {
        let pool = Arc::clone(&pool);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            for _ in 0..ITERS {
                if let Some(seg) = pool.pop() {
                    // SAFETY: `seg` is exclusively owned until re-pushed within
                    // this same iteration; ownership transfers back to the pool.
                    unsafe {
                        pool.push_unbounded(seg);
                    }
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("a worker thread panicked");
    }

    // Every worker re-pushes whatever it pops within the same iteration, so all
    // SEGMENTS are cached again. Drain and assert exact conservation.
    let mut drained: HashSet<*mut Segment> = HashSet::with_capacity(SEGMENTS);
    while let Some(seg) = pool.pop() {
        assert!(
            drained.insert(seg),
            "segment {seg:?} drained twice — duplication or a cycle in the stack"
        );
        // SAFETY: `seg` is exclusively owned after the pop; a popped node must
        // have a cleared link.
        unsafe {
            assert_eq!(
                (*seg)
                    .next_free_segment
                    .load(core::sync::atomic::Ordering::Relaxed),
                core::ptr::null_mut(),
                "popped segment {seg:?} still has a dangling next link"
            );
        }
    }
    assert_eq!(
        drained.len(),
        SEGMENTS,
        "lost or leaked a segment under contention (recovered {})",
        drained.len()
    );
    for seg in &originals {
        assert!(
            drained.contains(seg),
            "original segment {seg:?} was not recovered"
        );
    }

    for seg in originals {
        // SAFETY: each original was created by `Box::into_raw`, drained exactly
        // once above, and is freed exactly once here.
        unsafe {
            let _ = Box::from_raw(seg);
        }
    }
}

#[test]
fn huge_pool_concurrent_push_pop_and_take_all_preserve_bytes() {
    const THREADS: usize = 4;
    const ITERS: usize = 40;
    const SIZE: usize = 32 * 1024;
    const NODE: NumaNodeId = NumaNodeId::ZERO;

    let pool = Arc::new(GlobalHugePool::new());
    let segs: Vec<*mut Segment> = (0..THREADS)
        .map(|i| boxed_huge_segment(0x80_000 + i * 0x1_000, SIZE))
        .collect();
    for &seg in &segs {
        // SAFETY: each boxed segment is exclusively owned until pushed.
        unsafe { assert!(pool.try_push(seg, NODE)) };
    }

    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);
    for t in 0..THREADS {
        let pool = Arc::clone(&pool);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            for i in 0..ITERS {
                if (t + i) % 3 == 0 {
                    pool.check_and_repush_bucket(0, 1, THREADS * SIZE);
                // SAFETY: `pop` transfers exclusive ownership of the returned segment.
                } else if let Some(seg) = unsafe { pool.pop(SIZE, NODE) } {
                    pool.assert_bucket_bytes_within(0, 1, THREADS * SIZE);
                    // SAFETY: `seg` is exclusively owned and re-pushed once per pop.
                    unsafe { assert!(pool.try_push(seg, NODE)) };
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("worker panicked");
    }

    assert_eq!(pool.retained_blocks(), THREADS);
    assert_eq!(pool.retained_bytes(), THREADS * SIZE);
    for _ in 0..THREADS {
        // SAFETY: draining exclusively owned segments after all workers joined.
        let seg = unsafe { pool.pop(SIZE, NODE) }.expect("segment must remain cached");
        // SAFETY: each drained pointer originated from `Box::into_raw` once.
        unsafe { drop(Box::from_raw(seg)) };
    }
    assert_eq!(pool.retained_blocks(), 0);
    assert_eq!(pool.retained_bytes(), 0);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn huge_pool_purge_retains_segments_when_unmap_returns_false() {
    use core::sync::atomic::{AtomicBool, Ordering};
    use mnemosyne_core::MemoryBackend;
    use mnemosyne_core::constants::SEGMENT_SIZE;

    const FABRICATED_PURGE: usize = (1 << 45) + 9 * (1 << 34);
    const BLOCK_SIZE: usize = SEGMENT_SIZE;
    static REFUSE_UNMAP: AtomicBool = AtomicBool::new(true);

    struct RefusingPurgeBackend;
    // SAFETY: test-only stub returning a fabricated non-dereferenced address
    // for refused-release/purge tests; never handed to dereferencing callers.
    unsafe impl MemoryBackend for RefusingPurgeBackend {
        unsafe fn allocate(_size: usize) -> *mut u8 {
            core::ptr::without_provenance_mut(FABRICATED_PURGE)
        }
        unsafe fn deallocate(_ptr: *mut u8, _size: usize) -> bool {
            !REFUSE_UNMAP.swap(false, Ordering::Relaxed)
        }
    }

    REFUSE_UNMAP.store(true, Ordering::Relaxed);
    // SAFETY: fabricated span is never dereferenced and is unmapped before exit.
    let mapping = unsafe { crate::mapping::map::<RefusingPurgeBackend>(BLOCK_SIZE) };
    assert!(!mapping.is_null());

    let pool = GlobalHugePool::new();
    let seg = boxed_huge_segment(FABRICATED_PURGE, BLOCK_SIZE);
    // SAFETY: `seg` is exclusively owned and matches `BLOCK_SIZE`.
    unsafe { assert!(pool.try_push(seg, NumaNodeId::ZERO)) };

    // SAFETY: exclusive pool access; first deallocate refuses, so `purge_counted` retains `seg`.
    let released = unsafe { pool.purge_counted::<RefusingPurgeBackend>() };
    assert_eq!(released, 0);
    assert_eq!(pool.retained_blocks(), 1);
    assert_eq!(pool.retained_bytes(), BLOCK_SIZE);

    // SAFETY: exclusive pool access; pops back the single retained `seg`.
    let recovered = unsafe { pool.pop(BLOCK_SIZE, NumaNodeId::ZERO) }
        .expect("refused-unmap segment must stay cached in the pool");
    assert_eq!(recovered, seg);
    assert_eq!(pool.retained_blocks(), 0);
    assert_eq!(pool.retained_bytes(), 0);

    // SAFETY: second deallocate succeeds and cleans up the registry entry.
    assert!(unsafe { crate::mapping::unmap::<RefusingPurgeBackend>(mapping, BLOCK_SIZE) });
    // SAFETY: `recovered` came from `Box::into_raw` and is reclaimed once here.
    unsafe { drop(Box::from_raw(recovered)) };
}
