//! Huge-pool tests: bucket indexing, bucket fan-out, exact-bucket
//! restoration of rejected heads, admission by actual bucket bytes,
//! over-provisioned-bucket skipping, and the runtime arena-stat counters.

use super::pool::{GlobalHugePool, HasSegmentPool};
use super::stats::arena_memory_stats;
use super::tests::FailingReleaseBackend;
use mnemosyne_core::types::Segment;
use std::boxed::Box;
use themis::NumaNodeId;

mod concurrency;

#[test]
fn test_huge_pool_log2_bucketing() {
    use super::pool::huge_pool::huge_bucket_index;

    // Boundary at 16 KiB
    assert_eq!(huge_bucket_index(0), 0);
    assert_eq!(huge_bucket_index(16384), 0);
    assert_eq!(huge_bucket_index(16385), 1);

    // Power of two transitions
    assert_eq!(huge_bucket_index(32768), 1); // 32 KiB
    assert_eq!(huge_bucket_index(32769), 2);
    assert_eq!(huge_bucket_index(65536), 2); // 64 KiB
    assert_eq!(huge_bucket_index(65537), 3);
    assert_eq!(huge_bucket_index(1048576), 6); // 1 MiB
    assert_eq!(huge_bucket_index(1048577), 7);
    assert_eq!(huge_bucket_index(16 * 1024 * 1024), 10); // 16 MiB
    // Sizes beyond MAX_CACHED_HUGE_SIZE saturate to the last live bucket
    // (they are never pushed; only over-sized pop requests reach here).
    assert_eq!(huge_bucket_index(16 * 1024 * 1024 + 1), 10);
    assert_eq!(huge_bucket_index(512 * 1024 * 1024), 10);
}

#[test]
fn test_huge_pool_bucket_count_derived_from_max_cached_size() {
    use super::pool::huge_pool::{HUGE_SIZE_BUCKETS, huge_bucket_index};

    // SSOT pin: the bucket fan-out is exactly index(MAX_CACHED_HUGE_SIZE) + 1,
    // so no bucket is unreachable dead state under `try_push`'s size gate.
    assert_eq!(
        HUGE_SIZE_BUCKETS,
        huge_bucket_index(GlobalHugePool::MAX_CACHED_HUGE_SIZE) + 1
    );
    // 16 KiB (bucket 0) through 16 MiB (bucket 10) in log2 steps.
    assert_eq!(HUGE_SIZE_BUCKETS, 11);
}

/// Boxes a minimal `Segment` carrying the huge mapping length the pool reads.
///
/// The zeroed remainder is never exposed to allocator code that relies on the
/// full production `Segment::initialize` invariant.
fn boxed_huge_segment(raw: usize, block_size: usize) -> *mut Segment {
    // SAFETY: an all-zero bit pattern is a valid starting value for the
    // initializer to overwrite.
    let segment: *mut Segment = Box::into_raw(Box::new(unsafe { core::mem::zeroed() }));
    // SAFETY: `segment` is the live Box allocation just created.
    unsafe {
        Segment::initialize(
            segment,
            core::ptr::without_provenance_mut(raw),
            NumaNodeId::ZERO,
        )
    };
    // SAFETY: `segment` is the live Box allocation just created above, so
    // mutating its page-0 size metadata through the raw pointer is exclusive.
    unsafe {
        (*segment).huge_mapping_bytes = mnemosyne_core::HugeMappingBytes::new(block_size);
    }
    segment
}

#[test]
fn test_huge_pool_exact_bucket_restores_rejected_head() {
    let pool = GlobalHugePool::new();
    // All four blocks land in bucket 1 ((16 KiB, 32 KiB]). Pushing the fitting
    // block first buries it at the bottom of the LIFO stack under three
    // undersized rejects (top-down order after the pushes: c, b, a, fitting).
    let fitting = boxed_huge_segment(0x20000, 24 * 1024);
    let small_a = boxed_huge_segment(0x30000, 17 * 1024);
    let small_b = boxed_huge_segment(0x40000, 18 * 1024);
    let small_c = boxed_huge_segment(0x50000, 19 * 1024);

    // SAFETY: each pushed segment is a live, initialized Box allocation
    // from `boxed_huge_segment` that this test exclusively owns until the
    // matching `pop` or the final `Box::from_raw`.
    unsafe {
        assert!(
            pool.try_push(fitting, NumaNodeId::ZERO),
            "fitting segment must be cached"
        );
        for small in [small_a, small_b, small_c] {
            assert!(
                pool.try_push(small, NumaNodeId::ZERO),
                "undersized same-bucket segment must be cached"
            );
        }
    }
    assert_eq!(pool.retained_blocks(), 4);
    assert_eq!(pool.retained_bytes(), (24 + 17 + 18 + 19) * 1024);

    // SAFETY: `pop` hands the segment to this test as sole owner; it stays
    // a live Box allocation until the final `Box::from_raw`.
    let popped = unsafe { pool.pop(20 * 1024, NumaNodeId::ZERO) }
        .expect("same-size bucket must scan past undersized heads");
    assert_eq!(popped, fitting);
    // SAFETY: `popped` is the live Box allocation of `fitting`, owned by
    // this test, so reading its link field is a plain atomic load.
    unsafe {
        assert_eq!(
            (*popped)
                .next_free_segment
                .load(core::sync::atomic::Ordering::Relaxed),
            core::ptr::null_mut()
        );
    }

    // Count and byte conservation: exactly the three rejects remain cached.
    assert_eq!(pool.retained_blocks(), 3);
    assert_eq!(pool.retained_bytes(), (17 + 18 + 19) * 1024);

    // The rejected chain is spliced back in walk order, preserving the
    // original LIFO order (c, b, a): a request every reject satisfies must
    // pop them head-first in that exact order, proving each rejected segment
    // is still retrievable with intact size metadata and cleared links.
    for (expected, expected_size) in [
        (small_c, 19 * 1024),
        (small_b, 18 * 1024),
        (small_a, 17 * 1024),
    ] {
        // SAFETY: `pop` returns a segment this test pushed and again owns
        // exclusively; it stays a live Box allocation until `Box::from_raw`.
        let restored = unsafe { pool.pop(16 * 1024 + 1, NumaNodeId::ZERO) }
            .expect("rejected segment must be restored to the bucket");
        assert_eq!(restored, expected);
        // SAFETY: `restored` equals `expected`, a live Box allocation owned
        // by this test, so reading its metadata and link field is sound.
        unsafe {
            assert_eq!((*restored).huge_mapping_bytes.get(), expected_size);
            assert_eq!(
                (*restored)
                    .next_free_segment
                    .load(core::sync::atomic::Ordering::Relaxed),
                core::ptr::null_mut()
            );
        }
    }
    assert_eq!(pool.retained_blocks(), 0);
    assert_eq!(pool.retained_bytes(), 0);
    // SAFETY: the pool is empty, so `pop` returns `None` and transfers no
    // segment.
    assert!(
        unsafe { pool.pop(16 * 1024, NumaNodeId::ZERO) }.is_none(),
        "no segment may remain after all rejects were drained"
    );

    for segment in [fitting, small_a, small_b, small_c] {
        // SAFETY: each segment came from `Box::into_raw` in
        // `boxed_huge_segment` and the pool no longer holds it, so this is
        // the single reclaiming `Box::from_raw`.
        unsafe {
            let _ = Box::from_raw(segment);
        }
    }
}

#[test]
fn test_huge_pool_admission_uses_actual_bucket_bytes() {
    use super::pool::huge_pool::huge_bucket_index;

    const BUCKET: usize = 9;
    const SMALL_BLOCK_SIZE: usize = 4 * 1024 * 1024 + 64 * 1024;
    const LARGE_BLOCK_SIZE: usize = 6 * 1024 * 1024 + 64 * 1024;

    assert_eq!(huge_bucket_index(SMALL_BLOCK_SIZE), BUCKET);
    assert_eq!(huge_bucket_index(LARGE_BLOCK_SIZE), BUCKET);

    let pool = GlobalHugePool::new();
    let small_count = GlobalHugePool::MAX_CACHED_HUGE_BYTES_PER_BAND / SMALL_BLOCK_SIZE;
    let mut small_segments = Vec::with_capacity(small_count);
    for index in 0..small_count {
        let segment = boxed_huge_segment(0x80000 + index * 0x1000, SMALL_BLOCK_SIZE);
        // SAFETY: `segment` is the live, initialized Box allocation just returned by
        // `boxed_huge_segment`; this test owns it exclusively and nothing else
        // aliases it, which satisfies `try_push`'s exclusive-segment contract.
        unsafe {
            assert!(
                pool.try_push(segment, NumaNodeId::ZERO),
                "small same-bucket segment {index} must be cached"
            );
        }
        small_segments.push(segment);
    }

    // This saturates the lower-band byte budget, but the upper-band budget
    // still admits the larger mapping. Partitioning the budget prevents a
    // common smaller mapping class from starving a neighboring reuse class.
    let large_segment = boxed_huge_segment(0x100000, LARGE_BLOCK_SIZE);
    // SAFETY: `large_segment` is the live, initialized Box allocation just returned by
    // `boxed_huge_segment`; this test owns it exclusively and nothing else
    // aliases it, which satisfies `try_push`'s exclusive-segment contract.
    unsafe {
        assert!(
            pool.try_push(large_segment, NumaNodeId::ZERO),
            "a larger mapping must fit while the byte budget has room"
        );
    }
    assert_eq!(pool.retained_blocks(), small_count + 1);
    assert_eq!(
        pool.retained_bytes(),
        small_count * SMALL_BLOCK_SIZE + LARGE_BLOCK_SIZE
    );

    // SAFETY: `pop` transfers exclusive ownership of the returned segment to
    // this test; the pointer is a segment pushed above, so it is a live Box
    // allocation that stays valid until the final `Box::from_raw` below.
    let popped_large = unsafe { pool.pop(LARGE_BLOCK_SIZE, NumaNodeId::ZERO) }
        .expect("the larger same-bucket mapping must remain retrievable");
    assert_eq!(popped_large, large_segment);
    assert_eq!(pool.retained_blocks(), small_count);
    assert_eq!(pool.retained_bytes(), small_count * SMALL_BLOCK_SIZE);

    for expected in small_segments.into_iter().rev() {
        // SAFETY: `pop` transfers exclusive ownership of the returned segment to
        // this test; the pointer is a segment pushed above, so it is a live Box
        // allocation that stays valid until the `Box::from_raw` in this iteration.
        let popped = unsafe { pool.pop(SMALL_BLOCK_SIZE, NumaNodeId::ZERO) }
            .expect("every small mapping must remain retrievable");
        assert_eq!(popped, expected);
        // SAFETY: `popped` came from `Box::into_raw` in `boxed_huge_segment`, the
        // pool no longer holds it after the `pop` above, and it is not used again, so
        // this is the single reclaiming `Box::from_raw`.
        unsafe {
            let _ = Box::from_raw(popped);
        }
    }
    // SAFETY: `popped_large` came from `Box::into_raw` in `boxed_huge_segment`, the
    // pool no longer holds it after its `pop` above, and it is not used again, so
    // this is the single reclaiming `Box::from_raw`.
    unsafe {
        let _ = Box::from_raw(popped_large);
    }
    assert_eq!(pool.retained_blocks(), 0);
    assert_eq!(pool.retained_bytes(), 0);
}

#[test]
fn test_huge_pool_pop_skips_over_provisioned_buckets() {
    use super::pool::huge_pool::HUGE_POP_FIT_CAP;

    let pool = GlobalHugePool::new();
    // Ground the test's size choices in the cap: bucket 10's exclusive lower
    // bound (8 MiB) is beyond HUGE_POP_FIT_CAP x 20 KiB (inadmissible), while
    // bucket 2's (32 KiB) is within it (admissible).
    const {
        assert!(8 * 1024 * 1024 >= HUGE_POP_FIT_CAP * 20 * 1024);
        assert!(32 * 1024 < HUGE_POP_FIT_CAP * 20 * 1024);
    }

    // A cached 16 MiB block (bucket 10) must NOT satisfy a ~20 KiB-class
    // request (bucket 1): bucket 10's smallest possible block (8 MiB + 1)
    // exceeds HUGE_POP_FIT_CAP (4) x 20 KiB, so the scan stops long before it
    // and the pop misses instead of over-provisioning ~800x.
    let oversized = boxed_huge_segment(0x60000, 16 * 1024 * 1024);
    // SAFETY: `oversized` is the live, initialized Box allocation just returned by
    // `boxed_huge_segment`; this test owns it exclusively and nothing else
    // aliases it, which satisfies `try_push`'s exclusive-segment contract.
    unsafe {
        assert!(
            pool.try_push(oversized, NumaNodeId::ZERO),
            "16 MiB block must be cached"
        );
    }
    // SAFETY: `pop` hands over only the segment it returns, and this call
    // returns `None` (asserted below), so no ownership transfers and
    // `oversized` stays cached in the pool.
    assert!(
        unsafe { pool.pop(20 * 1024, NumaNodeId::ZERO) }.is_none(),
        "a block beyond the fit cap must miss, not over-provision"
    );
    // The miss leaves the oversized block cached.
    assert_eq!(pool.retained_blocks(), 1);
    assert_eq!(pool.retained_bytes(), 16 * 1024 * 1024);

    // A higher bucket within the cap still hits: a 64 KiB block (bucket 2)
    // serves a 20 KiB request because bucket 2's lower bound (32 KiB) is
    // below 4 x 20 KiB = 80 KiB.
    let medium = boxed_huge_segment(0x70000, 64 * 1024);
    // SAFETY: `medium` is the live, initialized Box allocation just returned by
    // `boxed_huge_segment`; this test owns it exclusively and nothing else
    // aliases it, which satisfies `try_push`'s exclusive-segment contract.
    unsafe {
        assert!(
            pool.try_push(medium, NumaNodeId::ZERO),
            "64 KiB block must be cached"
        );
    }
    // SAFETY: `pop` transfers exclusive ownership of the returned segment to
    // this test; the pointer is a segment pushed above, so it is a live Box
    // allocation that stays valid until the final `Box::from_raw` below.
    let popped = unsafe { pool.pop(20 * 1024, NumaNodeId::ZERO) }
        .expect("a higher bucket within the fit cap must still serve the request");
    assert_eq!(popped, medium);
    assert_eq!(pool.retained_blocks(), 1);
    assert_eq!(pool.retained_bytes(), 16 * 1024 * 1024);

    // The oversized block itself is retrievable by a request it fits within
    // the cap (16 MiB request, exact bucket).
    // SAFETY: `pop` transfers exclusive ownership of the returned segment to
    // this test; the pointer is a segment pushed above, so it is a live Box
    // allocation that stays valid until the final `Box::from_raw` below.
    let reclaimed = unsafe { pool.pop(16 * 1024 * 1024, NumaNodeId::ZERO) }
        .expect("exact-bucket request must retrieve the 16 MiB block");
    assert_eq!(reclaimed, oversized);
    assert_eq!(pool.retained_blocks(), 0);
    assert_eq!(pool.retained_bytes(), 0);

    for segment in [oversized, medium] {
        // SAFETY: `oversized` and `medium` came from `Box::into_raw` in
        // `boxed_huge_segment`, both were popped out of the pool above, and
        // each appears once in the array, so each gets a single reclaiming
        // `Box::from_raw`.
        unsafe {
            let _ = Box::from_raw(segment);
        }
    }
}

#[test]
fn test_arena_stats_report_runtime_retained_cap() {
    use mnemosyne_core::options::{MnemosyneOptions, set_options};

    // Lower the runtime cap below the compile-time limit: the stat must track
    // the enforced runtime value (what `try_push_retained` reads), not the
    // compile-time `MAX_RETAINED_SEGMENTS_LIMIT`.
    set_options(MnemosyneOptions::default().with_max_retained_segments(7));
    let stats = arena_memory_stats::<FailingReleaseBackend>();
    assert_eq!(stats.max_retained_free_segments, 7);

    // Restore the default; the stat must follow it. Compare against the
    // default option itself rather than the compile-time limit: the two are
    // equal in ordinary builds, but under Miri the default is deliberately 0
    // (options.rs suppresses retention so Miri's leak evidence stays focused
    // on live allocations). Asserting the constant encoded that build-specific
    // coincidence and made this test fail under Miri for no defect.
    set_options(MnemosyneOptions::default());
    let stats = arena_memory_stats::<FailingReleaseBackend>();
    assert_eq!(
        stats.max_retained_free_segments,
        MnemosyneOptions::default().max_retained_segments
    );
}

#[test]
fn test_arena_stats_track_huge_pool_blocks_and_bytes() {
    let before = arena_memory_stats::<FailingReleaseBackend>();

    let block = boxed_huge_segment(0x90000, 24 * 1024);
    // SAFETY: `block` is the live, initialized Box allocation just returned by
    // `boxed_huge_segment`; this test owns it exclusively and nothing else
    // aliases it, which satisfies `try_push`'s exclusive-segment contract.
    unsafe {
        assert!(
            FailingReleaseBackend::global_huge_pool().try_push(block, NumaNodeId::ZERO),
            "huge block must be cached"
        );
    }
    let during = arena_memory_stats::<FailingReleaseBackend>();
    assert_eq!(during.retained_huge_blocks, before.retained_huge_blocks + 1);
    assert_eq!(
        during.retained_huge_bytes,
        before.retained_huge_bytes + 24 * 1024
    );

    // SAFETY: `pop` transfers exclusive ownership of the returned segment to
    // this test; the assertion below checks it is `block`, a live Box
    // allocation that stays valid until the final `Box::from_raw`.
    let popped =
        unsafe { FailingReleaseBackend::global_huge_pool().pop(24 * 1024, NumaNodeId::ZERO) }
            .expect("cached huge block must be retrievable");
    assert_eq!(popped, block);
    let after = arena_memory_stats::<FailingReleaseBackend>();
    assert_eq!(after.retained_huge_blocks, before.retained_huge_blocks);
    assert_eq!(after.retained_huge_bytes, before.retained_huge_bytes);

    // SAFETY: `block` came from `Box::into_raw` in `boxed_huge_segment`, the
    // pool no longer holds it after the `pop` above, and it is not used again, so
    // this is the single reclaiming `Box::from_raw`.
    unsafe {
        let _ = Box::from_raw(block);
    }
}

#[test]
fn test_huge_pool_pop_fitting_takes_short_blocks_the_caller_accepts() {
    const MIB: usize = 1024 * 1024;
    let pool = GlobalHugePool::new();
    // Lower and upper band of the bucket a 3.5 MiB request selects.
    let lower = boxed_huge_segment(0x20000, 2 * MIB + 64 * 1024);
    let upper = boxed_huge_segment(0x30000, 3 * MIB + 64 * 1024);
    let request = 3 * MIB + MIB / 2;
    // SAFETY: both segments are live Box allocations this test owns until the
    // pushes, and again after the pops; the predicate only reads a segment the
    // walk owns.
    unsafe {
        assert!(pool.try_push(lower, NumaNodeId::ZERO));
        assert!(pool.try_push(upper, NumaNodeId::ZERO));
        // By length alone neither fits, and both survive the walk.
        assert!(pool.pop(request, NumaNodeId::ZERO).is_none());
        assert_eq!(pool.retained_blocks(), 2);
        assert_eq!(pool.retained_bytes(), 5 * MIB + 128 * 1024);
        // The caller can accept a block from either band.
        for (accepted, left) in [(lower, 1), (upper, 0)] {
            let popped =
                pool.pop_fitting(request, NumaNodeId::ZERO, &|segment| segment == accepted);
            assert_eq!(popped, Some(accepted));
            assert_eq!(pool.retained_blocks(), left);
        }
        assert_eq!(pool.retained_bytes(), 0);

        // A request no cached block can come within `SEGMENT_ALIGN` of misses
        // without walking the last bucket.
        let max = GlobalHugePool::MAX_CACHED_HUGE_SIZE;
        (*upper).huge_mapping_bytes = mnemosyne_core::HugeMappingBytes::new(max);
        assert!(pool.try_push(upper, NumaNodeId::ZERO));
        let beyond = max + mnemosyne_core::constants::SEGMENT_ALIGN + 1;
        assert!(
            pool.pop_fitting(beyond, NumaNodeId::ZERO, &|_| panic!(
                "no block may be offered"
            ))
            .is_none()
        );
        assert_eq!(pool.pop(max, NumaNodeId::ZERO), Some(upper));
        drop(Box::from_raw(lower));
        drop(Box::from_raw(upper));
    }
}

#[test]
fn test_huge_pool_pop_fitting_reuses_lower_bucket_within_segment_align_slack() {
    const MIB: usize = 1024 * 1024;
    const KIB: usize = 1024;
    let pool = GlobalHugePool::new();
    // Mirrors a 20 KiB allocation whose OS base happened to be 2 MiB-aligned:
    // its mapping is 2 MiB + 84 KiB (bucket 8, Lower), holding 2 MiB + 20 KiB
    // of payload, whose derived layout is 4 MiB + 84 KiB (bucket 9, Lower).
    let cached_size = 2 * MIB + 84 * KIB;
    let request_size = cached_size + mnemosyne_core::constants::SEGMENT_ALIGN;
    assert!(
        crate::segment::pool::huge_pool::huge_bucket_index(cached_size)
            < crate::segment::pool::huge_pool::huge_bucket_index(request_size)
    );

    let cached = boxed_huge_segment(0x20000, cached_size);
    // SAFETY: `cached` is a live Box allocation owned by this test.
    unsafe {
        assert!(pool.try_push(cached, NumaNodeId::ZERO));
        assert!(pool.pop(request_size, NumaNodeId::ZERO).is_none());
        assert_eq!(pool.retained_blocks(), 1);

        let popped = pool.pop_fitting(request_size, NumaNodeId::ZERO, &|seg| seg == cached);
        assert_eq!(popped, Some(cached));
        assert_eq!(pool.retained_blocks(), 0);
        assert_eq!(pool.retained_bytes(), 0);
        drop(Box::from_raw(cached));
    }
}
