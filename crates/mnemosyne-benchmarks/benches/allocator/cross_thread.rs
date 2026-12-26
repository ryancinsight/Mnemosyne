use criterion::{Criterion, Throughput};
use std::alloc::System;
use std::hint::black_box;

#[cfg(jemalloc_available)]
use super::compat::bench_jemalloc;
use super::constants::{
    CROSS_THREAD_ALLOCS, HUGE_LAYOUT, LARGE_LAYOUT, MEDIUM_LAYOUT, SATURATED_THREAD_ALLOCS,
    SMALL_LAYOUT, THREAD_ALLOCS, THREAD_SWEEP, THREADS,
};
use super::failure::benchmark_failure;
#[cfg(feature = "snmalloc")]
use super::platform::snmalloc_skips;
use super::registration::{bench_column, bench_sole_column};
use super::workers::{HandoffWorker, ThreadCycleWorkers};

pub fn bench_cross_thread_free(c: &mut Criterion) {
    static MNEMOSYNE: mnemosyne::Mnemosyne = mnemosyne::Mnemosyne;
    static SYSTEM: System = System;
    static MIMALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;
    static RPMALLOC: rpmalloc::RpMalloc = rpmalloc::RpMalloc;
    #[cfg(feature = "snmalloc")]
    static SNMALLOC: snmalloc_rs::SnMalloc = snmalloc_rs::SnMalloc;
    #[cfg(jemalloc_available)]
    static JEMALLOC: bench_jemalloc::Jemalloc = bench_jemalloc::Jemalloc;

    let mut group = c.benchmark_group("Cross-thread free handoff");
    for (name, layout) in [
        ("small/32", SMALL_LAYOUT),
        ("medium/1024", MEDIUM_LAYOUT),
        ("large/8192", LARGE_LAYOUT),
        ("huge/2m", HUGE_LAYOUT),
    ] {
        let count = if layout.size() > 64 * 1024 {
            8 // Avoid high memory pressure for huge allocations
        } else {
            CROSS_THREAD_ALLOCS
        };
        group.throughput(Throughput::Elements(count as u64));
        let mnemosyne_worker = HandoffWorker::new(&MNEMOSYNE);
        bench_column(&mut group, "Mnemosyne", name, &layout, |b, layout| {
            b.iter(|| mnemosyne_worker.alloc_then_handoff(*layout, count))
        });
        drop(mnemosyne_worker);

        let system_worker = HandoffWorker::new(&SYSTEM);
        bench_column(&mut group, "System", name, &layout, |b, layout| {
            b.iter(|| system_worker.alloc_then_handoff(*layout, count))
        });
        drop(system_worker);

        let mimalloc_worker = HandoffWorker::new(&MIMALLOC);
        bench_column(&mut group, "MiMalloc", name, &layout, |b, layout| {
            b.iter(|| mimalloc_worker.alloc_then_handoff(*layout, count))
        });
        drop(mimalloc_worker);

        let rpmalloc_worker = HandoffWorker::new(&RPMALLOC);
        bench_column(&mut group, "RpMalloc", name, &layout, |b, layout| {
            b.iter(|| rpmalloc_worker.alloc_then_handoff(*layout, count))
        });
        drop(rpmalloc_worker);

        #[cfg(feature = "snmalloc")]
        if !snmalloc_skips(name) {
            let snmalloc_worker = HandoffWorker::new(&SNMALLOC);
            bench_column(&mut group, "SnMalloc", name, &layout, |b, layout| {
                b.iter(|| snmalloc_worker.alloc_then_handoff(*layout, count))
            });
            drop(snmalloc_worker);
        }

        #[cfg(jemalloc_available)]
        {
            let jemalloc_worker = HandoffWorker::new(&JEMALLOC);
            bench_column(&mut group, "Jemalloc", name, &layout, |b, layout| {
                b.iter(|| jemalloc_worker.alloc_then_handoff(*layout, count))
            });
            drop(jemalloc_worker);
        }
    }

    let stats = mnemosyne::memory_stats();
    if stats.retained_free_segments > stats.max_retained_free_segments {
        benchmark_failure(
            "cross-thread free handoff",
            "retained free segments exceeded configured maximum",
        );
    }
    black_box(stats);
    group.finish();
}

pub fn bench_multithreaded_alloc(c: &mut Criterion) {
    static MNEMOSYNE: mnemosyne::Mnemosyne = mnemosyne::Mnemosyne;
    static SYSTEM: System = System;
    static MIMALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;
    static RPMALLOC: rpmalloc::RpMalloc = rpmalloc::RpMalloc;
    #[cfg(feature = "snmalloc")]
    static SNMALLOC: snmalloc_rs::SnMalloc = snmalloc_rs::SnMalloc;
    #[cfg(jemalloc_available)]
    static JEMALLOC: bench_jemalloc::Jemalloc = bench_jemalloc::Jemalloc;

    {
        let mut group = c.benchmark_group("Threaded small allocation cycles");
        group.throughput(Throughput::Elements((THREADS * THREAD_ALLOCS) as u64));

        let mnemosyne_workers = ThreadCycleWorkers::new(&MNEMOSYNE, SMALL_LAYOUT);
        bench_sole_column(&mut group, "Mnemosyne", |b| {
            b.iter(|| mnemosyne_workers.run())
        });
        drop(mnemosyne_workers);

        let system_workers = ThreadCycleWorkers::new(&SYSTEM, SMALL_LAYOUT);
        bench_sole_column(&mut group, "System", |b| b.iter(|| system_workers.run()));
        drop(system_workers);

        let mimalloc_workers = ThreadCycleWorkers::new(&MIMALLOC, SMALL_LAYOUT);
        bench_sole_column(&mut group, "MiMalloc", |b| {
            b.iter(|| mimalloc_workers.run())
        });
        drop(mimalloc_workers);

        let rpmalloc_workers = ThreadCycleWorkers::new(&RPMALLOC, SMALL_LAYOUT);
        bench_sole_column(&mut group, "RpMalloc", |b| {
            b.iter(|| rpmalloc_workers.run())
        });
        drop(rpmalloc_workers);

        #[cfg(feature = "snmalloc")]
        {
            let snmalloc_workers = ThreadCycleWorkers::new(&SNMALLOC, SMALL_LAYOUT);
            bench_sole_column(&mut group, "SnMalloc", |b| {
                b.iter(|| snmalloc_workers.run())
            });
            drop(snmalloc_workers);
        }

        #[cfg(jemalloc_available)]
        {
            let jemalloc_workers = ThreadCycleWorkers::new(&JEMALLOC, SMALL_LAYOUT);
            bench_sole_column(&mut group, "Jemalloc", |b| {
                b.iter(|| jemalloc_workers.run())
            });
            drop(jemalloc_workers);
        }
        group.finish();
    }

    {
        let mut group = c.benchmark_group("Threaded medium allocation cycles");
        group.throughput(Throughput::Elements((THREADS * THREAD_ALLOCS) as u64));

        let mnemosyne_workers = ThreadCycleWorkers::new(&MNEMOSYNE, MEDIUM_LAYOUT);
        bench_sole_column(&mut group, "Mnemosyne", |b| {
            b.iter(|| mnemosyne_workers.run())
        });
        drop(mnemosyne_workers);

        let system_workers = ThreadCycleWorkers::new(&SYSTEM, MEDIUM_LAYOUT);
        bench_sole_column(&mut group, "System", |b| b.iter(|| system_workers.run()));
        drop(system_workers);

        let mimalloc_workers = ThreadCycleWorkers::new(&MIMALLOC, MEDIUM_LAYOUT);
        bench_sole_column(&mut group, "MiMalloc", |b| {
            b.iter(|| mimalloc_workers.run())
        });
        drop(mimalloc_workers);

        let rpmalloc_workers = ThreadCycleWorkers::new(&RPMALLOC, MEDIUM_LAYOUT);
        bench_sole_column(&mut group, "RpMalloc", |b| {
            b.iter(|| rpmalloc_workers.run())
        });
        drop(rpmalloc_workers);

        #[cfg(feature = "snmalloc")]
        {
            let snmalloc_workers = ThreadCycleWorkers::new(&SNMALLOC, MEDIUM_LAYOUT);
            bench_sole_column(&mut group, "SnMalloc", |b| {
                b.iter(|| snmalloc_workers.run())
            });
            drop(snmalloc_workers);
        }

        #[cfg(jemalloc_available)]
        {
            let jemalloc_workers = ThreadCycleWorkers::new(&JEMALLOC, MEDIUM_LAYOUT);
            bench_sole_column(&mut group, "Jemalloc", |b| {
                b.iter(|| jemalloc_workers.run())
            });
            drop(jemalloc_workers);
        }
        group.finish();
    }
}

pub fn bench_thread_count_sweep(c: &mut Criterion) {
    static MNEMOSYNE: mnemosyne::Mnemosyne = mnemosyne::Mnemosyne;
    static SYSTEM: System = System;
    static MIMALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;
    static RPMALLOC: rpmalloc::RpMalloc = rpmalloc::RpMalloc;
    #[cfg(feature = "snmalloc")]
    static SNMALLOC: snmalloc_rs::SnMalloc = snmalloc_rs::SnMalloc;
    #[cfg(jemalloc_available)]
    static JEMALLOC: bench_jemalloc::Jemalloc = bench_jemalloc::Jemalloc;

    let mut group = c.benchmark_group("Thread count scaling");
    for &thread_count in &THREAD_SWEEP {
        let id = format!("workers/{thread_count}");
        group.throughput(Throughput::Elements((thread_count * THREAD_ALLOCS) as u64));

        let mnemosyne_workers =
            ThreadCycleWorkers::new_with_thread_count(&MNEMOSYNE, SMALL_LAYOUT, thread_count);
        bench_column(&mut group, "Mnemosyne", id.as_str(), &(), |b, _| {
            b.iter(|| mnemosyne_workers.run())
        });
        drop(mnemosyne_workers);

        let system_workers =
            ThreadCycleWorkers::new_with_thread_count(&SYSTEM, SMALL_LAYOUT, thread_count);
        bench_column(&mut group, "System", id.as_str(), &(), |b, _| {
            b.iter(|| system_workers.run())
        });
        drop(system_workers);

        let mimalloc_workers =
            ThreadCycleWorkers::new_with_thread_count(&MIMALLOC, SMALL_LAYOUT, thread_count);
        bench_column(&mut group, "MiMalloc", id.as_str(), &(), |b, _| {
            b.iter(|| mimalloc_workers.run())
        });
        drop(mimalloc_workers);

        let rpmalloc_workers =
            ThreadCycleWorkers::new_with_thread_count(&RPMALLOC, SMALL_LAYOUT, thread_count);
        bench_column(&mut group, "RpMalloc", id.as_str(), &(), |b, _| {
            b.iter(|| rpmalloc_workers.run())
        });
        drop(rpmalloc_workers);

        #[cfg(feature = "snmalloc")]
        {
            let snmalloc_workers =
                ThreadCycleWorkers::new_with_thread_count(&SNMALLOC, SMALL_LAYOUT, thread_count);
            bench_column(&mut group, "SnMalloc", id.as_str(), &(), |b, _| {
                b.iter(|| snmalloc_workers.run())
            });
            drop(snmalloc_workers);
        }

        #[cfg(jemalloc_available)]
        {
            let jemalloc_workers =
                ThreadCycleWorkers::new_with_thread_count(&JEMALLOC, SMALL_LAYOUT, thread_count);
            bench_column(&mut group, "Jemalloc", id.as_str(), &(), |b, _| {
                b.iter(|| jemalloc_workers.run())
            });
            drop(jemalloc_workers);
        }
    }
    group.finish();
}

pub fn bench_saturated_multithreaded_alloc(c: &mut Criterion) {
    static MNEMOSYNE: mnemosyne::Mnemosyne = mnemosyne::Mnemosyne;
    static SYSTEM: System = System;
    static MIMALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;
    static RPMALLOC: rpmalloc::RpMalloc = rpmalloc::RpMalloc;
    #[cfg(feature = "snmalloc")]
    static SNMALLOC: snmalloc_rs::SnMalloc = snmalloc_rs::SnMalloc;
    #[cfg(jemalloc_available)]
    static JEMALLOC: bench_jemalloc::Jemalloc = bench_jemalloc::Jemalloc;

    let mut group = c.benchmark_group("Threaded saturated small allocation cycles");
    group.throughput(Throughput::Elements(
        (THREADS * SATURATED_THREAD_ALLOCS) as u64,
    ));

    let mnemosyne_workers = ThreadCycleWorkers::new(&MNEMOSYNE, SMALL_LAYOUT);
    bench_sole_column(&mut group, "Mnemosyne", |b| {
        b.iter(|| mnemosyne_workers.run_with_iterations(SATURATED_THREAD_ALLOCS))
    });
    drop(mnemosyne_workers);

    let system_workers = ThreadCycleWorkers::new(&SYSTEM, SMALL_LAYOUT);
    bench_sole_column(&mut group, "System", |b| {
        b.iter(|| system_workers.run_with_iterations(SATURATED_THREAD_ALLOCS))
    });
    drop(system_workers);

    let mimalloc_workers = ThreadCycleWorkers::new(&MIMALLOC, SMALL_LAYOUT);
    bench_sole_column(&mut group, "MiMalloc", |b| {
        b.iter(|| mimalloc_workers.run_with_iterations(SATURATED_THREAD_ALLOCS))
    });
    drop(mimalloc_workers);

    let rpmalloc_workers = ThreadCycleWorkers::new(&RPMALLOC, SMALL_LAYOUT);
    bench_sole_column(&mut group, "RpMalloc", |b| {
        b.iter(|| rpmalloc_workers.run_with_iterations(SATURATED_THREAD_ALLOCS))
    });
    drop(rpmalloc_workers);

    #[cfg(feature = "snmalloc")]
    {
        let snmalloc_workers = ThreadCycleWorkers::new(&SNMALLOC, SMALL_LAYOUT);
        bench_sole_column(&mut group, "SnMalloc", |b| {
            b.iter(|| snmalloc_workers.run_with_iterations(SATURATED_THREAD_ALLOCS))
        });
        drop(snmalloc_workers);
    }

    #[cfg(jemalloc_available)]
    {
        let jemalloc_workers = ThreadCycleWorkers::new(&JEMALLOC, SMALL_LAYOUT);
        bench_sole_column(&mut group, "Jemalloc", |b| {
            b.iter(|| jemalloc_workers.run_with_iterations(SATURATED_THREAD_ALLOCS))
        });
        drop(jemalloc_workers);
    }

    group.finish();
}
