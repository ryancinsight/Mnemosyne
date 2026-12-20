//! `ScratchPool` and `ScratchBank` borrowing, reentrancy, and panic-resilience tests.

extern crate std;
use super::super::bank::ScratchBank;
use super::super::element::DEFAULT_SCRATCH_ALIGN;
use super::super::pool::{MAX_POOL_SLOTS, ScratchPool};

#[test]
fn scratch_bank_reports_slot_capacity_and_can_shrink_all_slots() {
    let bank = ScratchBank::<f64, 3>::new();
    bank.prewarm::<0>(256);
    bank.prewarm::<1>(128);
    bank.prewarm::<2>(64);

    assert_eq!(bank.capacity::<0>(), 256);
    assert_eq!(bank.slot_capacity::<1>(0), 128);
    assert_eq!(
        bank.total_capacity_bytes::<2>(),
        64 * core::mem::size_of::<f64>()
    );

    bank.shrink_all_slots();
    assert_eq!(bank.capacity::<0>(), 0);
    assert_eq!(bank.capacity::<1>(), 0);
    assert_eq!(bank.capacity::<2>(), 0);
}

#[test]
fn scratch_pool_single_borrow() {
    let pool = ScratchPool::<f64>::new();
    pool.with_scratch(128, |scratch| {
        assert_eq!(scratch.len(), 128, "must return exactly n elements");
        scratch[0] = 42.0;
        assert_eq!(scratch[0], 42.0);
        assert_eq!(scratch.as_ptr() as usize % DEFAULT_SCRATCH_ALIGN, 0);
    });
    assert_eq!(pool.borrow_depth(), 0);
}

#[test]
fn scratch_pool_nested_borrows() {
    let pool = ScratchPool::<f32>::new();
    pool.with_scratch(64, |s1| {
        s1[0] = 1.0;
        assert_eq!(pool.borrow_depth(), 1);
        pool.with_scratch(128, |s2| {
            s2[0] = 2.0;
            assert_eq!(pool.borrow_depth(), 2);
            assert_eq!(s1[0], 1.0);
            assert_eq!(s2[0], 2.0);
        });
        assert_eq!(pool.borrow_depth(), 1);
    });
    assert_eq!(pool.borrow_depth(), 0);
}

#[test]
fn scratch_pool_overflow_to_owned() {
    let pool = ScratchPool::<f64>::new();
    fn nest(pool: &ScratchPool<f64>, depth: usize) {
        if depth == 0 {
            return;
        }
        pool.with_scratch(32, |_| {
            nest(pool, depth - 1);
        });
    }
    nest(&pool, MAX_POOL_SLOTS + 1);
    assert_eq!(pool.borrow_depth(), 0);
}

#[test]
fn scratch_pool_exact_length() {
    let pool = ScratchPool::<f64>::new();
    // First call: grow to 256.
    pool.with_scratch(256, |s| assert_eq!(s.len(), 256));
    // Second call: request 128 — must get exactly 128, not 256.
    pool.with_scratch(128, |s| assert_eq!(s.len(), 128));
    // Third call: request 512 — grows.
    pool.with_scratch(512, |s| assert_eq!(s.len(), 512));
}

#[test]
fn scratch_pool_no_rezero_on_reuse() {
    let pool = ScratchPool::<f64>::new();
    // Write data.
    pool.with_scratch(64, |s| {
        for (i, v) in s.iter_mut().enumerate() {
            *v = i as f64;
        }
    });
    // Reuse — data should still be present (not re-zeroed).
    pool.with_scratch(64, |s| {
        assert_eq!(s[0], 0.0); // first element was 0.0
        assert_eq!(s[63], 63.0); // last element was 63.0
    });
}

#[test]
fn scratch_pool_returns_value() {
    let pool = ScratchPool::<f64>::new();
    let sum = pool.with_scratch(100, |scratch| {
        for (i, v) in scratch.iter_mut().enumerate() {
            *v = i as f64;
        }
        scratch.iter().sum::<f64>()
    });
    assert_eq!(sum, (0..100).map(|i| i as f64).sum::<f64>());
}

#[cfg(feature = "eunomia")]
#[test]
fn eunomia_scratch_pool_preserves_values() {
    let single = ScratchPool::<eunomia::Complex<f32>>::new();
    single.with_scratch(2, |scratch| {
        assert_eq!(scratch.len(), 2);
        assert_eq!(scratch[0], eunomia::Complex::new(0.0, 0.0));
        scratch[0] = eunomia::Complex::new(1.25, -2.5);
        scratch[1] = eunomia::Complex::new(3.5, 4.75);
    });
    single.with_scratch(2, |scratch| {
        assert_eq!(scratch[0], eunomia::Complex::new(1.25, -2.5));
        assert_eq!(scratch[1], eunomia::Complex::new(3.5, 4.75));
    });

    let double = ScratchPool::<eunomia::Complex<f64>>::new();
    double.with_scratch(1, |scratch| {
        assert_eq!(scratch.as_ptr() as usize % DEFAULT_SCRATCH_ALIGN, 0);
        assert_eq!(scratch[0], eunomia::Complex::new(0.0, 0.0));
        scratch[0] = eunomia::Complex::new(-8.0, 13.0);
    });
    double.with_scratch(1, |scratch| {
        assert_eq!(scratch[0], eunomia::Complex::new(-8.0, 13.0));
    });
}

#[test]
fn with_slot_capacity_preallocates() {
    let pool = ScratchPool::<f32>::with_slot_capacity(512);
    pool.with_scratch(256, |scratch| {
        assert_eq!(scratch.len(), 256);
        assert_eq!(scratch.as_ptr() as usize % DEFAULT_SCRATCH_ALIGN, 0);
    });
}

#[test]
fn with_slot_capacity_tracks_all_slot_mirrors() {
    let pool = ScratchPool::<f64>::with_slot_capacity(128);
    for idx in 0..MAX_POOL_SLOTS {
        assert_eq!(
            pool.slot_capacity(idx),
            128,
            "slot {idx} mirror must match backing capacity"
        );
    }
    assert_eq!(
        pool.total_capacity_bytes(),
        MAX_POOL_SLOTS * 128 * core::mem::size_of::<f64>()
    );
}

#[test]
fn scratch_bank_preload_warms_every_pool_slot() {
    let bank = ScratchBank::<f64, 2>::new();
    bank.preload(&[64, 128, 256]);

    assert!(
        bank.capacity::<0>() >= 64,
        "primary slot in pool 0 should be woken"
    );
    assert!(
        bank.capacity::<1>() >= 64,
        "primary slot in pool 1 should be woken"
    );
    assert!(bank.total_capacity_bytes::<0>() >= 64 * core::mem::size_of::<f64>());
    assert!(bank.total_capacity_bytes::<1>() >= 64 * core::mem::size_of::<f64>());
}

#[test]
fn scratch_bank_slots_are_independent() {
    let bank = ScratchBank::<f64, 2>::new();
    bank.with_scratch::<0, _>(128, |first| {
        first[0] = 11.0;
        bank.with_scratch::<1, _>(64, |second| {
            second[0] = 29.0;
            assert_eq!(first[0], 11.0);
            assert_eq!(second[0], 29.0);
            assert_eq!(second.len(), 64);
        });
        assert_eq!(first[0], 11.0);
        assert_eq!(first.len(), 128);
    });
    assert!(bank.capacity::<0>() >= 128);
    assert!(bank.capacity::<1>() >= 64);
    assert_eq!(bank.borrow_depth::<0>(), 0);
    assert_eq!(bank.borrow_depth::<1>(), 0);
}

/// `capacity()` is reachable from inside a live `with_scratch` borrow through
/// entirely safe code, because both take `&self` and the pool is shared (its
/// documented home is `thread_local!`). Slot 0 backs both the depth-0 borrow and
/// the accessor, so the accessor must not derive a reference into the slot the
/// borrow already holds exclusively.
#[test]
fn capacity_is_readable_inside_a_live_borrow() {
    let pool = ScratchPool::<f64>::new();
    let capacity = pool.with_scratch(128, |_| pool.capacity());
    assert_eq!(capacity, 128, "slot 0 grew to exactly the requested length");
}

/// The same reentrancy, with the scratch slice used *after* the accessor call.
/// This is the shape a real caller has (read the capacity, then keep writing),
/// and the one that makes an aliasing violation observable: a shared read that
/// invalidated the live `&mut` would be caught here on the subsequent write.
#[test]
fn scratch_stays_writable_after_a_reentrant_capacity_read() {
    let pool = ScratchPool::<f64>::new();
    let (capacity, written) = pool.with_scratch(64, |scratch| {
        let capacity = pool.capacity();
        scratch[0] = 7.5;
        scratch[63] = -1.25;
        (capacity, scratch[0] + scratch[63])
    });
    assert_eq!(capacity, 64);
    assert_eq!(written, 6.25);
}

/// Nested borrows report slot 0's capacity, not the inner slot's: the inner
/// `with_scratch` takes slot 1, so growing it must not move the primary figure.
#[test]
fn capacity_tracks_the_primary_slot_across_nested_borrows() {
    let pool = ScratchPool::<f32>::new();
    pool.with_scratch(32, |outer| {
        outer[0] = 1.0;
        let outer_capacity = pool.capacity();
        assert_eq!(outer_capacity, 32);
        pool.with_scratch(256, |inner| {
            inner[0] = 2.0;
            assert_eq!(
                pool.capacity(),
                32,
                "the inner borrow uses slot 1, so slot 0's capacity is unchanged"
            );
        });
        assert_eq!(outer[0], 1.0);
    });
    assert_eq!(pool.capacity(), 32);
}

/// The bank accessor forwards to the pool accessor, so it inherits the same
/// reentrancy: slot `INDEX`'s capacity must be readable from inside that slot's
/// own live borrow.
#[test]
fn bank_capacity_is_readable_inside_a_live_borrow() {
    let bank = ScratchBank::<f64, 2>::new();
    let capacity = bank.with_scratch::<1, _>(48, |scratch| {
        let capacity = bank.capacity::<1>();
        scratch[0] = 3.0;
        capacity
    });
    assert_eq!(capacity, 48);
    assert_eq!(bank.capacity::<0>(), 0, "slot 0 was never borrowed");
}

#[test]
fn test_scratch_pool_panic_resilience() {
    let pool = ScratchPool::<f64>::new();
    let pool_ref = std::panic::AssertUnwindSafe(&pool);
    let result = std::panic::catch_unwind(move || {
        pool_ref.with_scratch(128, |_scratch| {
            assert_eq!(pool_ref.borrow_depth(), 1);
            panic!("intended panic inside closure");
        });
    });
    // The panic must be the closure's own, and the pool must have unwound
    // back to depth zero: `is_err` alone would also accept a panic raised by
    // the borrow accounting itself, which is the failure under test.
    let payload = result.expect_err("the closure's panic must propagate");
    let reason = payload
        .downcast_ref::<&str>()
        .copied()
        .expect("invariant: a `panic!` with a literal carries a &str payload");
    assert_eq!(reason, "intended panic inside closure");
    assert_eq!(
        pool.borrow_depth(),
        0,
        "the scratch borrow must be released along the unwind path"
    );
    assert_eq!(
        pool.borrow_depth(),
        0,
        "borrow depth must be restored to 0 after panic!"
    );
}

#[test]
fn scratch_pool_prewarm_grows_primary() {
    let pool = ScratchPool::<f64>::new();
    assert_eq!(pool.capacity(), 0);
    pool.prewarm(128);
    assert!(pool.capacity() >= 128);
}

#[test]
fn scratch_pool_shrink_all_slots_releases_memory() {
    let pool = ScratchPool::<u32>::new();
    pool.with_scratch(64, |_| {});
    assert!(pool.capacity() >= 64);
    pool.shrink_all_slots();
    assert_eq!(pool.capacity(), 0);
}
#[test]
fn scratch_pool_with_scratch_uninit_initialises_before_read() {
    let pool = ScratchPool::<u32>::new();
    // SAFETY: write every element through the raw pointer before reading it.
    let result = unsafe {
        pool.with_scratch_uninit(4, |raw| {
            let data = raw.cast::<u32>();
            for (index, value) in [0, 10, 20, 30].into_iter().enumerate() {
                data.add(index).write(value);
            }
            data.add(3).read()
        })
    };
    assert_eq!(result, 30);
    pool.with_scratch(4, |scratch| assert_eq!(scratch, [0, 10, 20, 30]));
}
