//! `ScratchPool` and `ScratchBank` release, preload, and bounded-growth tests.

extern crate std;
use super::super::bank::ScratchBank;
use super::super::pool::{MAX_POOL_SLOTS, ScratchPool};

#[test]
fn pool_release_reclaims_above_provision() {
    let pool = ScratchPool::<f64>::new();
    let mut max_seen = 0usize;
    for n in [128usize, 10_000, 16_384] {
        pool.with_scratch_bounded(n, |s| {
            assert_eq!(s.len(), n);
            s[0] = 1.0;
            max_seen = max_seen.max(n);
        });
    }
    assert_eq!(pool.capacity(), 20_000, "geometric growth leaves headroom");
    let caps = pool.release();
    assert_eq!(caps[0], 16_384, "kept exactly the working set");
    // The capacity mirror (the reentrant accessor) is unchanged by a warm pass:
    // growth would update it, so equality here is the no-new-allocation proof.
    let before = pool.capacity();
    pool.with_scratch_bounded(16_384, |s| {
        s[0] += 1.0;
    });
    assert_eq!(
        pool.capacity(),
        before,
        "post-release warm pass must not grow (allocate)"
    );
}

#[test]
fn bank_release_reclaims_every_pool_above_provision() {
    let bank = ScratchBank::<u32, 2>::new();
    bank.with_scratch_bounded::<0, _>(8, |_| {});
    bank.with_scratch::<0, _>(64, |_| {});
    bank.with_scratch_bounded::<1, _>(16, |_| {
        bank.with_scratch::<1, _>(32, |_| {});
    });
    assert_eq!(bank.capacity::<0>(), 64);
    assert_eq!(bank.slot_capacity::<1>(1), 32);
    assert_eq!(bank.release(), [[8, 0, 0, 0], [16, 0, 0, 0]]);
    assert_eq!(bank.total_capacity_bytes::<0>(), size_of::<[u32; 8]>());
    assert_eq!(bank.total_capacity_bytes::<1>(), size_of::<[u32; 16]>());
}

#[test]
fn bank_reset_makes_release_reclaim_every_pool() {
    let bank = ScratchBank::<u32, 2>::new();
    bank.with_scratch_bounded::<0, _>(8, |_| {});
    bank.with_scratch_bounded::<1, _>(16, |_| {});
    assert_eq!(bank.release(), [[8, 0, 0, 0], [16, 0, 0, 0]]);
    bank.reset();
    assert_eq!(bank.release(), [[0; MAX_POOL_SLOTS]; 2]);
    assert_eq!(bank.total_capacity_bytes::<0>(), 0);
    assert_eq!(bank.total_capacity_bytes::<1>(), 0);
}

#[test]
fn pool_release_without_provision_frees_everything() {
    let pool = ScratchPool::<f64>::new();
    pool.with_scratch(1_024, |s| {
        s[0] = 1.0;
    });
    let caps = pool.release();
    assert_eq!(caps[0], 0, "unprovisioned slot reclaims entirely");
    assert_eq!(pool.capacity(), 0, "capacity mirror follows the reclaim");
}

#[test]
fn pool_release_skips_busy_slots_and_reset_re_enables() {
    let pool = ScratchPool::<f64>::new();
    pool.with_scratch_bounded(4_096, |_| {
        pool.with_scratch_bounded(2_048, |_| {
            // Depths 0 and 1 are busy; only 2.. are idle (and unprovisioned).
            let caps = pool.release();
            assert_eq!(caps[0], 4_096, "busy slot reports its provision");
            assert_eq!(caps[1], 2_048);
            assert_eq!(caps[2], 0);
        });
    });
    let caps = pool.release();
    assert_eq!(caps[0], 4_096);
    // Depth 1 holds 2_048 exactly (its provision), so nothing is reclaimed and
    // the reported capacity is the held one.
    assert_eq!(caps[1], 2_048);
    pool.reset();
    let caps = pool.release();
    assert_eq!(caps[0], 0, "reset makes release reclaim everything");
    assert_eq!(caps[1], 0);
}

#[test]
fn pool_release_converges_across_growth_cycles() {
    // Three grow/shrink cycles; the pool must end at the high-water working
    // set and stay allocation-free on the warm path throughout.
    let pool = ScratchPool::<f64>::new();
    for &n in &[512usize, 65_536, 8_192] {
        pool.with_scratch_bounded(n, |_| {});
        pool.release();
    }
    // Provisions are high-water marks: the retained slot covers the largest
    // request of the whole cycle, not the latest one.
    assert_eq!(pool.release()[0], 65_536);
    // A working-set changeover (reset, run the new set, release) reclaims the
    // rest — the steady state tracks the current workload, not the historical
    // peak, once the consumer signals the changeover.
    pool.reset();
    pool.with_scratch_bounded(512, |_| {});
    assert_eq!(pool.release()[0], 512);
    let before = pool.capacity();
    pool.with_scratch_bounded(512, |s| {
        s[511] = 1.0;
    });
    assert_eq!(pool.capacity(), before, "warm pass stays allocation-free");
}

#[test]
fn total_capacity_counts_slots_grown_by_nested_borrows() {
    let pool: ScratchPool<f64> = ScratchPool::new();
    let element = size_of::<f64>();

    // Slot 0 from the outer borrow, slot 1 from the nested one. Reading the
    // total from *inside* the nested borrow is the case a slot-0-only answer
    // got wrong: both slots are grown, and one of them is held exclusively.
    pool.with_scratch(1024, |outer| {
        outer[0] = 1.0;
        pool.with_scratch(512, |inner| {
            inner[0] = 2.0;
            let total = pool.total_capacity_bytes();
            assert!(
                total >= (1024 + 512) * element,
                "total_capacity_bytes reported {total} bytes during a nested                  borrow, which cannot cover slot 0 (>=1024) plus slot 1 (>=512)                  at {element} bytes per element"
            );
            assert!(
                total > pool.capacity() * element,
                "the total must exceed slot 0 alone once a nested borrow has                  grown a second slot"
            );
        });
    });

    // The same total holds once every borrow has ended.
    let quiescent = pool.total_capacity_bytes();
    assert!(quiescent >= (1024 + 512) * element);

    let freed: usize = pool.release().iter().sum();
    assert_eq!(freed, 0, "release leaves every slot at zero capacity");
    assert_eq!(pool.total_capacity_bytes(), 0);
}

#[test]
fn uninit_callback_panic_leaves_no_uninitialized_length_behind() {
    // Exercise both existing spare capacity and geometric growth.
    for (initial_capacity, capacity_after_borrow) in [(16, 16), (4, 8)] {
        let pool = ScratchPool::<u64>::with_slot_capacity(initial_capacity);
        pool.with_scratch(4, |scratch| scratch.fill(7));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: the raw write is in bounds. The callback unwinds
            // rather than returning with a partially initialized range.
            unsafe {
                pool.with_scratch_uninit(6, |raw| {
                    assert_eq!(pool.capacity(), capacity_after_borrow);
                    raw.cast::<u64>().add(4).write(9);
                    panic!("callback unwinds after a partial write");
                })
            }
        }));
        let payload = panicked.expect_err("the callback must have unwound");
        assert_eq!(
            payload.downcast_ref::<&str>(),
            Some(&"callback unwinds after a partial write")
        );
        assert_eq!(pool.borrow_depth(), 0);
        assert_eq!(pool.capacity(), capacity_after_borrow);
        pool.with_scratch(6, |scratch| {
            assert_eq!(scratch, [7, 7, 7, 7, 0, 0]);
        });
    }
}
// ---- Phase 17: resize_with / fill_with -------------------------------------

#[test]
fn scratch_pool_preload_sets_capacity() {
    let pool = ScratchPool::<f64>::new();
    pool.preload(&[64, 128]);
    assert!(pool.slot_capacity(0) >= 64);
    assert!(pool.slot_capacity(1) >= 128);
}

// ── Bounded path stays amortized; release trims ─────────────────────────────

/// `with_scratch_bounded` grows geometrically like the unbounded path — an
/// exact-growth variant (`ensure_len_exact`) was evaluated and rejected
/// because it drops the amortized
/// doubling policy `ensure_len` exists to provide. The provision bound is
/// enforced by `release`, which trims the slot back to exactly the recorded
/// high-water request regardless of how far growth overshot it.
#[test]
fn scratch_pool_bounded_path_release_trims_to_provision() {
    let pool = ScratchPool::<f32>::new();

    // The next request is smaller than double the current capacity.
    pool.with_scratch_bounded(8192, |_| {});
    assert_eq!(pool.slot_capacity(0), 8192);

    // A larger bounded request may overshoot via geometric growth, exactly
    // like the unbounded path — the request itself is still satisfied.
    pool.with_scratch_bounded(12288, |scratch| {
        assert_eq!(scratch.len(), 12288);
    });
    assert_eq!(
        pool.slot_capacity(0),
        16384,
        "bounded growth doubles capacity"
    );

    // Release always clamps back to the recorded provision (12288), whether
    // or not growth overshot it.
    let caps = pool.release();
    assert_eq!(caps[0], 12288, "release must retain exactly the provision");
    assert_eq!(pool.slot_capacity(0), 12288);
}

/// Unbounded growth (with_scratch) is still allowed to overshoot for
/// amortization — this test pins that contract so we don't accidentally
/// restrict it.
#[test]
fn scratch_pool_unbounded_path_allows_geometric_overshoot() {
    let pool = ScratchPool::<f32>::new();
    pool.with_scratch(8192, |_| {});
    // A request that fits within capacity must not reallocate.
    let cap_before = pool.slot_capacity(0);
    pool.with_scratch(9000, |_| {});
    let cap_after = pool.slot_capacity(0);
    // Geometric policy: new capacity = max(9000, 8192*2) = 16384, not 9000.
    // Accept anything >= 9000.
    assert!(
        cap_after >= 9000,
        "unbounded growth must satisfy the request; got {}",
        cap_after
    );
    // And if a grow happened it must be at least as large as cap_before * 2.
    if cap_after > cap_before {
        assert!(
            cap_after >= cap_before.saturating_mul(2),
            "geometric policy: new cap {} must be >= prev*2 {}",
            cap_after,
            cap_before.saturating_mul(2)
        );
    }
}
