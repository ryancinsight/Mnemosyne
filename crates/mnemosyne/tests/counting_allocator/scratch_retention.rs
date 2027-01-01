//! Paired retention and allocation probe for a long-lived worker's scratch
//! (MN-SCRATCH-RELEASE-2026-09-03).
//!
//! It models how Apollo uses scratch on a Moirai worker: thread-local
//! [`ScratchPool`]s borrowed at nested depths (an input and an output buffer)
//! on every transform, and released by a worker-idle hook between workloads.
//! Each phase runs inside one [`measure`] window on the worker thread, so
//! allocation counts and retained bytes are read from the same events.

use std::thread;

// Count requests at the provider boundary. The facade bypasses the
// process allocator, so measuring the global wrapper alone misses them.
// The public facade path is independently exercised in scratch_owner.
#[cfg(not(miri))]
type ScratchPool<T> = mnemosyne_arena::scratch::pool::Pool<
    T,
    mnemosyne_arena::scratch::policy::Bound<
        mnemosyne::counting::CountingAllocator<mnemosyne::Mnemosyne>,
    >,
>;
// Match this harness's System allocator under Miri (ADR 0012).
use mnemosyne::counting::measure;
#[cfg(miri)]
use mnemosyne_arena::ScratchPool;

/// Transform sizes of one workload, largest last. Geometric growth from 3,000
/// to 5,000 elements leaves capacity above the largest request, so `release`
/// has headroom to return (sizes that land on a power of two leave none).
const WORKLOAD: [usize; 3] = [1_024, 3_000, 5_000];

thread_local! {
    static POOL: ScratchPool<f64> = const { ScratchPool::new() };
}

/// One pass of the workload: each transform borrows an input slot and, nested
/// inside it, an output slot, the way a planned transform does.
fn run_workload(bounded: bool) {
    POOL.with(|pool| {
        for n in WORKLOAD {
            let borrow = |pool: &ScratchPool<f64>, n: usize, f: &mut dyn FnMut(&mut [f64])| {
                if bounded {
                    pool.with_scratch_bounded(n, |s| f(s));
                } else {
                    pool.with_scratch(n, |s| f(s));
                }
            };
            borrow(pool, n, &mut |input| {
                input[0] = 1.0;
                borrow(pool, n, &mut |output| output[n - 1] = input[0]);
            });
        }
    });
}

fn retained_bytes() -> usize {
    POOL.with(ScratchPool::total_capacity_bytes)
}

/// Bounded borrows: the second pass is allocation-free, `release` returns
/// exactly the growth headroom, and the pass after it is allocation-free too.
#[test]
fn bounded_worker_scratch_keeps_the_working_set_and_returns_the_rest() {
    thread::spawn(|| {
        super::warm();
        let working_set = 2 * WORKLOAD[2] * size_of::<f64>();

        let ((), cold) = measure(|| run_workload(true));
        assert!(
            cold.allocations + cold.reallocations > 0,
            "first pass sizes the slots"
        );
        let after_cold = retained_bytes();
        assert!(
            after_cold > working_set,
            "growth leaves headroom: {after_cold} vs {working_set}"
        );

        let ((), warm) = measure(|| run_workload(true));
        assert_eq!(
            warm.allocations, 0,
            "second pass allocates nothing: {warm:?}"
        );
        assert_eq!(warm.reallocations, 0, "second pass grows nothing: {warm:?}");
        assert_eq!(retained_bytes(), after_cold);

        let (kept, release) = measure(|| POOL.with(ScratchPool::release));
        assert_eq!(
            &kept[..2],
            &[WORKLOAD[2]; 2],
            "each depth keeps its largest request"
        );
        assert_eq!(retained_bytes(), working_set, "only the working set stays");
        assert_eq!(
            release.allocations, 0,
            "release itself allocates nothing new"
        );
        assert!(
            release.reallocations + release.deallocations > 0,
            "release gives memory back: {release:?}"
        );
        assert_eq!(
            release.bytes_deallocated - release.bytes_allocated,
            after_cold - working_set,
            "release returns exactly the headroom above the working set: {release:?}"
        );

        let ((), after_release) = measure(|| run_workload(true));
        assert_eq!(
            after_release.allocations, 0,
            "warm pass after release: {after_release:?}"
        );
        assert_eq!(
            after_release.reallocations, 0,
            "warm pass after release: {after_release:?}"
        );
        assert_eq!(retained_bytes(), working_set);
    })
    .join()
    .expect("worker panicked");
}

/// Unbounded borrows record no provision, so `release` returns all of it and
/// the next pass sizes the slots again; `reset` gives bounded pools the same.
#[test]
fn unbounded_worker_scratch_is_returned_whole() {
    thread::spawn(|| {
        super::warm();
        run_workload(false);
        let held = retained_bytes();
        assert!(held > 0);

        let (kept, release) = measure(|| POOL.with(ScratchPool::release));
        assert_eq!(kept, [0; mnemosyne::MAX_POOL_SLOTS]);
        assert_eq!(retained_bytes(), 0, "an unprovisioned pool keeps nothing");
        assert_eq!(release.bytes_deallocated, held, "{release:?}");

        let ((), resized) = measure(|| run_workload(false));
        assert!(
            resized.allocations > 0,
            "the slots are sized again: {resized:?}"
        );

        run_workload(true);
        POOL.with(ScratchPool::reset);
        POOL.with(ScratchPool::release);
        assert_eq!(
            retained_bytes(),
            0,
            "reset clears provisions before release"
        );
    })
    .join()
    .expect("worker panicked");
}
