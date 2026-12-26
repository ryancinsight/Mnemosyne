use super::{RefusesRealloc, Unsatisfiable, warm};
use core::alloc::{GlobalAlloc, Layout};
use mnemosyne::counting::{
    AllocationAttempts, AllocationDelta, AttemptAllocator, CountingAllocator, measure,
    measure_attempts,
};
use std::alloc::System;
use std::sync::Barrier;
use std::thread;

fn layout(size: usize) -> Layout {
    let Ok(value) = Layout::from_size_align(size, 1) else {
        panic!("invalid test layout")
    };
    value
}

fn refused(size: usize) {
    // SAFETY: valid nonzero layout. This allocator always returns null.
    assert!(unsafe { AttemptAllocator::new(Unsatisfiable).alloc(layout(size)) }.is_null());
}

#[test]
fn failed_requests_leave_success_counts_and_original_block_intact() {
    warm();
    let fail = AttemptAllocator::new(CountingAllocator::new(Unsatisfiable));
    let resize = AttemptAllocator::new(CountingAllocator::new(RefusesRealloc));
    // SAFETY: all sizes are valid. The refused resize preserves ownership,
    // contents and the original layout used to free the block.
    unsafe {
        let p = resize.alloc(layout(16));
        assert!(!p.is_null());
        p.write(37);
        let (((), successes), attempts) = measure_attempts(|| {
            measure(|| {
                assert!(fail.alloc(layout(7)).is_null());
                assert!(fail.alloc_zeroed(layout(11)).is_null());
                assert!(resize.realloc(p, layout(16), 29).is_null());
            })
        });
        assert_eq!(p.read(), 37);
        resize.dealloc(p, layout(16));
        assert_eq!(successes, AllocationDelta::default());
        assert_eq!(
            attempts,
            Some(
                AllocationAttempts::default()
                    .with_alloc(1)
                    .with_alloc_zeroed(1)
                    .with_realloc(1)
                    .with_requested_bytes(47)
            )
        );
    }
}

#[test]
fn full_targets_are_independent_of_net_growth_and_releases() {
    warm();
    let heap = AttemptAllocator::new(CountingAllocator::new(System));
    assert_eq!(size_of_val(&heap), size_of::<System>());
    let (((), attempts), successes) = measure(|| {
        measure_attempts(|| {
            // SAFETY: all layouts use alignment one. Only non-null results are
            // accessed and each successful resize replaces the previous block.
            unsafe {
                let zero = heap.alloc_zeroed(layout(9));
                assert!(!zero.is_null());
                assert_eq!(zero.read_volatile(), 0);
                heap.dealloc(zero, layout(9));
                let mut p = heap.alloc(layout(16));
                assert!(!p.is_null());
                p.write_volatile(123);
                for (old, new) in [(16, 64), (64, 8), (8, 8)] {
                    p = heap.realloc(p, layout(old), new);
                    assert!(!p.is_null());
                    assert_eq!(p.read_volatile(), 123);
                }
                heap.dealloc(p, layout(8));
            }
        })
    });
    let counts = attempts.expect("small window");
    assert_eq!(counts.operations(), 5);
    assert_eq!(
        counts,
        AllocationAttempts::default()
            .with_alloc(1)
            .with_alloc_zeroed(1)
            .with_realloc(3)
            .with_requested_bytes(105)
    );
    assert_eq!(
        successes,
        AllocationDelta::default()
            .with_allocations(2)
            .with_deallocations(2)
            .with_reallocations(3)
            .with_bytes_allocated(73)
            .with_bytes_deallocated(73)
    );
    assert_eq!(successes.bytes_retained(), 0);
}

#[test]
fn unwind_merges_once_and_restores_the_previous_scope() {
    // Only direct calls use AttemptAllocator here, excluding panic machinery.
    let (value, outer) = measure_attempts(|| {
        refused(2);
        let failure = std::panic::catch_unwind(|| {
            measure_attempts(|| {
                refused(3);
                panic!("inner");
            })
        });
        assert!(failure.is_err());
        let ((), child) = measure_attempts(|| refused(5));
        assert_eq!(child.expect("child").requested_bytes, 5);
        refused(7);
        42
    });
    assert_eq!(value, 42);
    let counts = outer.expect("outer");
    assert_eq!((counts.operations(), counts.requested_bytes), (4, 17));
    assert!(std::panic::catch_unwind(|| measure_attempts(|| panic!("outer"))).is_err());
    refused(11);
    assert_eq!(
        measure_attempts(|| ()).1,
        Some(AllocationAttempts::default())
    );
}

#[test]
fn overlapping_threads_keep_independent_windows() {
    let barrier = Barrier::new(2);
    let run = |n| {
        measure_attempts(|| {
            barrier.wait();
            refused(n);
            barrier.wait();
        })
        .1
        .expect("one request")
    };
    thread::scope(|s| {
        let worker = s.spawn(|| run(91));
        let local = run(27);
        let remote = worker.join().expect("worker");
        assert_eq!((local.operations(), local.requested_bytes), (1, 27));
        assert_eq!((remote.operations(), remote.requested_bytes), (1, 91));
    });
}

#[test]
fn exact_limit_child_overflow_and_merge_overflow_are_distinct() {
    let limit = || {
        refused(isize::MAX as usize);
        refused(isize::MAX as usize);
        refused(1);
    };
    let ((), outer) = measure_attempts(|| {
        refused(1);
        let ((), exact) = measure_attempts(limit);
        assert_eq!(exact.expect("exact maximum").requested_bytes, usize::MAX);
        // Parent overflowed on merge. A new child is still independent.
        assert_eq!(
            measure_attempts(|| refused(4))
                .1
                .expect("child")
                .requested_bytes,
            4
        );
    });
    assert_eq!(outer, None);
    let ((), parent) = measure_attempts(|| {
        let (value, child) = measure_attempts(|| {
            limit();
            refused(1);
            refused(2);
            17
        });
        assert_eq!((value, child), (17, None));
    });
    assert_eq!(parent, None);
    assert_eq!(
        measure_attempts(|| ()).1,
        Some(AllocationAttempts::default())
    );
}
