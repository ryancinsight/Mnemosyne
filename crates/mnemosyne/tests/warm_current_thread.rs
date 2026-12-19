//! Verifies that `warm_current_thread` records exactly one balanced class-0
//! allocation and free through `Mnemosyne`.
//!
//! This harness is its own test binary because the per-class bin statistics are
//! process-wide statics, so no other allocating test shares this process.

use std::thread;

use mnemosyne::{bin_snapshot, warm_current_thread};

#[test]
fn warm_current_thread_records_one_balanced_allocation() {
    thread::spawn(|| {
        let before = bin_snapshot(0).expect("size class 0 must exist");
        assert_eq!(before.alloc_count, 0, "expected isolated baseline allocs");
        assert_eq!(
            before.dealloc_count, 0,
            "expected isolated baseline deallocs"
        );
        assert_eq!(
            before.requested_bytes, 0,
            "expected isolated baseline requested bytes"
        );

        warm_current_thread();

        let after = bin_snapshot(0).expect("size class 0 must exist");
        assert_eq!(
            after.alloc_count, 1,
            "expected warm_current_thread to record one class-0 allocation"
        );
        assert_eq!(
            after.dealloc_count, 1,
            "expected warm_current_thread to record one class-0 deallocation"
        );
        assert_eq!(
            after.requested_bytes, 8,
            "expected warm_current_thread to request 8 bytes"
        );
        assert_eq!(
            after.live_estimate, 0,
            "expected warm_current_thread to leave no live class-0 blocks"
        );
    })
    .join()
    .expect("worker thread must not panic");
}
