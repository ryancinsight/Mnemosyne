//! Rejection must preserve the last admitted request at each nesting depth.
#![cfg(panic = "unwind")]
use mnemosyne_arena::ScratchPool;
use mnemosyne_arena::scratch::MAX_POOL_SLOTS;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

fn trace() -> tracing::subscriber::DefaultGuard {
    tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_test_writer()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    )
}

fn exercise(pool: &ScratchPool<u64>, depth: usize, retained: usize) {
    let _span = tracing::info_span!("bounded", depth, retained).entered();
    let before = tracing::info_span!("arrange").in_scope(|| {
        if retained > 0 {
            pool.with_scratch_bounded(retained, |data| data.fill(17));
        }
        pool.with_scratch(retained + 1, |data| data[retained] = 29);
        pool.slot_capacity(depth)
    });
    let called = Cell::new(false);
    let rejected = tracing::info_span!("act").in_scope(|| {
        catch_unwind(AssertUnwindSafe(|| {
            // Even before alignment, this many words exceed isize::MAX bytes.
            let impossible = (isize::MAX as usize) / size_of::<u64>() + 1;
            pool.with_scratch_bounded(impossible, |_| called.set(true));
        }))
    });
    tracing::info_span!("assert").in_scope(|| {
        assert_eq!(
            rejected
                .err()
                .as_deref()
                .and_then(|cause| cause.downcast_ref::<&str>()),
            Some(&"AlignedVec: capacity overflow")
        );
        assert!(!called.get());
        assert_eq!(usize::from(pool.borrow_depth()), depth);
        assert_eq!(pool.slot_capacity(depth), before);
        assert_eq!(pool.release()[depth], retained);
        assert_eq!(pool.slot_capacity(depth), retained);
        pool.with_scratch_bounded(retained, |data| assert!(data.iter().all(|&x| x == 17)));
    });
    if depth + 1 < MAX_POOL_SLOTS {
        pool.with_scratch(1, |outer| {
            outer[0] = 41;
            exercise(pool, depth + 1, retained);
            assert_eq!(outer[0], 41);
        });
    }
}

#[test]
fn impossible_growth_preserves_each_slots_release_target() {
    let _trace = trace();
    for retained in [0, 3, 17] {
        let pool = ScratchPool::new();
        exercise(&pool, 0, retained);
        assert_eq!(pool.release(), [retained; MAX_POOL_SLOTS]);
        assert_eq!(
            pool.total_capacity_bytes(),
            retained * MAX_POOL_SLOTS * size_of::<u64>()
        );
    }
}

#[test]
fn callback_unwind_keeps_successfully_admitted_provision() {
    let _trace = trace();
    let pool = tracing::info_span!("arrange").in_scope(ScratchPool::<u64>::new);
    let result = tracing::info_span!("act").in_scope(|| {
        catch_unwind(AssertUnwindSafe(|| {
            pool.with_scratch_bounded(5, |values| {
                values.copy_from_slice(&[2, 3, 5, 7, 11]);
                assert_eq!(pool.release()[0], 5);
                panic!("consumer failed after admission");
            });
        }))
    });
    tracing::info_span!("assert").in_scope(|| {
        assert_eq!(
            result
                .err()
                .as_deref()
                .and_then(|cause| cause.downcast_ref::<&str>()),
            Some(&"consumer failed after admission")
        );
        assert_eq!(pool.release()[0], 5);
        pool.with_scratch(5, |data| assert_eq!(data, [2, 3, 5, 7, 11]));
    });
}
