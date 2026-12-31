//! Public counter-reading API and internal helpers for [`super`]'s
//! per-size-class allocation telemetry.

use core::sync::atomic::Ordering;
use mnemosyne_core::constants::NUM_SIZE_CLASSES;
use mnemosyne_core::size_class::class_to_size;

use super::batch;
use super::snapshot::BinSnapshot;

/// Flushes the TLS batch then sums one field across every class entry.
///
/// Both [`total_alloc_count`] and [`total_requested_bytes`] share this body.
#[inline]
fn sum_alloc_counter(read: impl Fn(&batch::AllocClassCounters) -> u64) -> u64 {
    batch::flush_current_thread();
    batch::ALLOC_COUNTERS
        .iter()
        .map(read)
        .fold(0u64, u64::saturating_add)
}

/// Constructs a [`BinSnapshot`] for a single size class.
///
/// Non-generic SSOT shared by [`bin_snapshot`] and [`all_bin_snapshots`],
/// eliminating the 5-line construction that previously appeared in both.
/// Callers must flush the per-thread batch counters first.
#[inline(always)]
fn make_bin_snapshot(class: usize) -> BinSnapshot {
    let alloc_entry = &batch::ALLOC_COUNTERS[class];
    let alloc_count = alloc_entry.alloc_count.load(Ordering::Relaxed);
    let requested_bytes = alloc_entry.requested_bytes.load(Ordering::Relaxed);
    let dealloc_count = batch::DEALLOC_COUNTERS[class]
        .dealloc_count
        .load(Ordering::Relaxed);
    let block_size = class_to_size(class);
    BinSnapshot {
        alloc_count,
        dealloc_count,
        alloc_bytes: batch::allocation_bytes(alloc_count, block_size),
        requested_bytes,
        block_size,
        live_estimate: alloc_count.saturating_sub(dealloc_count),
    }
}

/// Returns a snapshot for size class `class`, or `None` if out of range.
#[must_use]
pub fn bin_snapshot(class: usize) -> Option<BinSnapshot> {
    if class >= NUM_SIZE_CLASSES {
        return None;
    }
    batch::flush_current_thread();
    Some(make_bin_snapshot(class))
}

/// Returns snapshots for all `NUM_SIZE_CLASSES` size classes.
#[must_use]
pub fn all_bin_snapshots() -> [BinSnapshot; NUM_SIZE_CLASSES] {
    batch::flush_current_thread();
    core::array::from_fn(make_bin_snapshot)
}

/// Returns the index of the hottest size class (highest alloc_count), or
/// `None` when nothing has ever been allocated.
#[must_use]
pub fn hottest_class() -> Option<usize> {
    let snapshots = all_bin_snapshots();
    snapshots
        .iter()
        .enumerate()
        .max_by_key(|(_, s)| s.alloc_count)
        .and_then(|(idx, s)| if s.alloc_count > 0 { Some(idx) } else { None })
}

/// Process-wide live bytes in the small allocator: sum of `live_estimate ×
/// block_size` across all classes.
#[must_use]
pub fn total_live_bytes() -> u64 {
    all_bin_snapshots()
        .iter()
        .map(|s| s.live_bytes())
        .fold(0u64, u64::saturating_add)
}

/// Process-wide total allocation count across all small size classes.
#[must_use]
pub fn total_alloc_count() -> u64 {
    sum_alloc_counter(|c| c.alloc_count.load(Ordering::Relaxed))
}

/// Resets all per-class counters to zero.
///
/// Useful for marking the start of a profiling window so subsequent
/// snapshots reflect only activity since the reset.
pub fn reset_bin_stats() {
    // Advance the reset generation BEFORE zeroing, so any subsequent flush
    // across a quiescent or externally synchronized boundary observes the new
    // generation and discards stale pre-reset counts and requested bytes.
    //
    // Relaxed suffices for that synchronized boundary: the flush guard compares
    // this single variable against its own stamped value (coherence-ordered),
    // and external synchronization orders the reset before the later flush.
    // Without external quiescence, a concurrent flush preempted between its
    // generation check and `fetch_add` can still land after the zeroing loop.
    batch::RESET_GENERATION.fetch_add(1, Ordering::Relaxed);
    batch::flush_current_thread();
    for class in 0..NUM_SIZE_CLASSES {
        let alloc_entry = &batch::ALLOC_COUNTERS[class];
        alloc_entry.alloc_count.store(0, Ordering::Relaxed);
        alloc_entry.requested_bytes.store(0, Ordering::Relaxed);
        batch::DEALLOC_COUNTERS[class]
            .dealloc_count
            .store(0, Ordering::Relaxed);
    }
}

/// Flushes the calling thread's pending bin-stats batch to the global counters.
///
/// `bin_snapshot` and `all_bin_snapshots` call this automatically; invoke
/// it explicitly before reading from a different thread.
#[inline]
pub fn flush_tls_stats() {
    batch::flush_current_thread();
}

/// One-line human-readable summary of process-wide bin stats.
#[must_use]
pub fn summary_line() -> std::string::String {
    let snapshots = all_bin_snapshots();
    let total_allocs: u64 = snapshots
        .iter()
        .map(|s| s.alloc_count)
        .fold(0, u64::saturating_add);
    let live: u64 = snapshots
        .iter()
        .map(BinSnapshot::live_bytes)
        .fold(0, u64::saturating_add);
    let alloc_bytes: u64 = snapshots
        .iter()
        .map(|s| s.alloc_bytes)
        .fold(0, u64::saturating_add);
    let requested_bytes: u64 = snapshots
        .iter()
        .map(|s| s.requested_bytes)
        .fold(0, u64::saturating_add);
    let int_frag_pct = if alloc_bytes == 0 || requested_bytes == 0 {
        0.0
    } else {
        (alloc_bytes.saturating_sub(requested_bytes) as f64 / alloc_bytes as f64).min(1.0) * 100.0
    };
    let hottest = snapshots
        .iter()
        .enumerate()
        .filter(|(_, s)| s.alloc_count > 0)
        .max_by_key(|(_, s)| s.alloc_count)
        .map(|(cls, _)| cls);
    match hottest {
        Some(cls) => std::format!(
            "allocs={total_allocs} live_bytes={live} int_frag={int_frag_pct:.1}% hottest_class={cls}({}b)",
            class_to_size(cls)
        ),
        None => std::format!(
            "allocs={total_allocs} live_bytes={live} int_frag={int_frag_pct:.1}% hottest_class=none"
        ),
    }
}

/// Process-wide cumulative user-requested bytes across all small size classes.
///
/// Populated by TLS-batched `record_alloc_with_size` calls on small
/// allocations; calling this flushes the current thread's pending batches.
#[must_use]
pub fn total_requested_bytes() -> u64 {
    sum_alloc_counter(|c| c.requested_bytes.load(Ordering::Relaxed))
}

/// Process-wide internal fragmentation ratio:
/// `(total_alloc_bytes - total_requested_bytes) / total_alloc_bytes`.
///
/// Returns `0.0` when `total_alloc_bytes == 0` or `total_requested_bytes == 0`
/// (e.g. before any `record_alloc_with_size` calls).
#[must_use]
pub fn total_internal_fragmentation() -> f64 {
    let snapshots = all_bin_snapshots();
    let alloc: u64 = snapshots
        .iter()
        .map(|s| s.alloc_bytes)
        .fold(0, u64::saturating_add);
    let requested: u64 = snapshots
        .iter()
        .map(|s| s.requested_bytes)
        .fold(0, u64::saturating_add);
    if alloc == 0 || requested == 0 {
        return 0.0;
    }
    let waste = alloc.saturating_sub(requested);
    (waste as f64 / alloc as f64).min(1.0)
}

/// Returns the current value of the reset generation counter.
///
/// Increments monotonically on every [`reset_bin_stats`] call. Useful
/// for asserting that a snapshot spans exactly one reset-free window.
#[inline]
#[must_use]
pub fn reset_generation_count() -> u32 {
    batch::RESET_GENERATION.load(Ordering::Relaxed)
}

/// Returns the fractional distribution of `alloc_count` across all size
/// classes as an array of `f64` values in `[0.0, 1.0]` that sum to 1.0.
///
/// The `i`-th element is `alloc_count[i] / total_alloc_count`. If no
/// allocations have been recorded, every element is `0.0`.
///
/// Useful for understanding which size classes dominate the workload.
#[must_use]
pub fn alloc_distribution() -> [f64; NUM_SIZE_CLASSES] {
    let snapshots = all_bin_snapshots();
    let total: u64 = snapshots
        .iter()
        .map(|s| s.alloc_count)
        .fold(0, u64::saturating_add);
    if total == 0 {
        return [0.0; NUM_SIZE_CLASSES];
    }
    let mut dist = [0.0f64; NUM_SIZE_CLASSES];
    for (i, s) in snapshots.iter().enumerate() {
        dist[i] = s.alloc_count as f64 / total as f64;
    }
    dist
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::batch::{
        AllocClassCounters, DeallocClassCounter, FLUSH_BATCH, PendingAlloc, PendingDealloc,
        RESET_GENERATION, record_alloc_with_size,
    };
    use super::{
        NUM_SIZE_CLASSES, all_bin_snapshots, bin_snapshot, class_to_size, flush_tls_stats,
        reset_bin_stats, reset_generation_count,
    };

    #[test]
    fn pending_counts_flush_without_dropping_observations() {
        let _guard = crate::local_alloc::TEST_LOCK.acquire();
        let global = [const {
            AllocClassCounters {
                alloc_count: core::sync::atomic::AtomicU64::new(0),
                requested_bytes: core::sync::atomic::AtomicU64::new(0),
            }
        }; NUM_SIZE_CLASSES];
        let mut pending = PendingAlloc::new();

        for i in 0..FLUSH_BATCH {
            pending.record(3, u64::from(i) + 1, &global);
        }

        let expected_bytes = u64::from(FLUSH_BATCH) * (u64::from(FLUSH_BATCH) + 1) / 2;
        assert_eq!(
            global[3]
                .alloc_count
                .load(core::sync::atomic::Ordering::Relaxed),
            u64::from(FLUSH_BATCH)
        );
        assert_eq!(
            global[3]
                .requested_bytes
                .load(core::sync::atomic::Ordering::Relaxed),
            expected_bytes
        );
        assert_eq!(pending.count, 0);
        assert_eq!(pending.requested_bytes, 0);
    }

    #[test]
    fn generation_counter_discards_stale_batches() {
        let _guard = crate::local_alloc::TEST_LOCK.acquire();
        // Build pending alloc and dealloc slots with the CURRENT generation.
        let alloc_global = [const {
            AllocClassCounters {
                alloc_count: core::sync::atomic::AtomicU64::new(0),
                requested_bytes: core::sync::atomic::AtomicU64::new(0),
            }
        }; NUM_SIZE_CLASSES];
        let dealloc_global = [const {
            DeallocClassCounter {
                dealloc_count: core::sync::atomic::AtomicU64::new(0),
            }
        }; NUM_SIZE_CLASSES];
        let mut pending_alloc = PendingAlloc::new();
        let mut pending_dealloc = PendingDealloc::new();
        // Prime both slots so `generation` is stamped.
        pending_alloc.record(2, 48, &alloc_global);
        pending_dealloc.record(2, &dealloc_global);
        // Advance the global generation (simulates a reset_bin_stats call).
        RESET_GENERATION.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        // Flush: both batches are stale and must be discarded.
        pending_alloc.flush(&alloc_global);
        pending_dealloc.flush(&dealloc_global);
        assert_eq!(
            alloc_global[2]
                .alloc_count
                .load(core::sync::atomic::Ordering::Relaxed),
            0,
            "stale alloc batch must not flush after generation advance"
        );
        assert_eq!(
            alloc_global[2]
                .requested_bytes
                .load(core::sync::atomic::Ordering::Relaxed),
            0,
            "stale requested_bytes must not flush after generation advance"
        );
        assert_eq!(
            dealloc_global[2]
                .dealloc_count
                .load(core::sync::atomic::Ordering::Relaxed),
            0,
            "stale dealloc batch must not flush after generation advance"
        );
        assert_eq!(pending_alloc.requested_bytes, 0);
        // Undo the generation increment to avoid interfering with other tests.
        RESET_GENERATION.fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
    }

    /// Multi-threaded boundary proof for MN-BIN-STATS-RESET-BOUNDARY.
    ///
    /// Verifies that `reset_bin_stats` advances the generation counter, which
    /// is the mechanism that makes it a true profiling boundary: TLS batches
    /// stamped with an older generation are discarded on flush rather than
    /// added to the fresh post-reset counters. The single-thread property is
    /// proven by `generation_counter_discards_stale_batches`; this test
    /// confirms the public API increments the counter monotonically so the
    /// generation-based discard is actually triggered.
    #[test]
    fn reset_bin_stats_monotonically_advances_generation() {
        let _guard = crate::local_alloc::TEST_LOCK.acquire();
        let gen_before = reset_generation_count();
        reset_bin_stats();
        let gen_after = reset_generation_count();
        assert!(
            gen_after > gen_before,
            "reset_bin_stats must advance the generation counter: \
             before={gen_before} after={gen_after}"
        );
        // Post-reset: all class counters must be zero (this thread has no live
        // pending batch since `reset_bin_stats` also flushes the calling thread).
        for (class, snap) in all_bin_snapshots().iter().enumerate() {
            assert_eq!(
                snap.alloc_count, 0,
                "class {class} alloc_count must be zero immediately after reset"
            );
            assert_eq!(
                snap.dealloc_count, 0,
                "class {class} dealloc_count must be zero immediately after reset"
            );
            assert_eq!(
                snap.requested_bytes, 0,
                "class {class} requested_bytes must be zero immediately after reset"
            );
        }
    }

    #[test]
    fn derived_allocation_bytes_match_the_class_stride() {
        let _guard = crate::local_alloc::TEST_LOCK.acquire();
        for snapshot in all_bin_snapshots() {
            assert_eq!(
                snapshot.alloc_bytes,
                snapshot
                    .alloc_count
                    .saturating_mul(u64::try_from(snapshot.block_size).unwrap_or(u64::MAX)),
                "allocation bytes must be derived from the immutable class stride"
            );
        }
    }

    #[test]
    fn snapshots_preserve_the_public_range_contract() {
        assert!(bin_snapshot(NUM_SIZE_CLASSES).is_none());
    }

    /// Cross-thread boundary proof for MN-BIN-STATS-RESET-BOUNDARY: a batch
    /// accumulated on another thread before `reset_bin_stats` runs must not
    /// leak into the post-reset counters once that thread finally flushes.
    #[test]
    fn reset_excludes_a_batch_pending_on_another_thread() {
        let _guard = crate::local_alloc::TEST_LOCK.acquire();
        const CLASS: usize = 5;
        // Both counts stay below FLUSH_BATCH, so neither batch flushes on its
        // own and only the explicit flushes move the global counter.
        const PRE_RESET: u16 = FLUSH_BATCH / 2;
        const POST_RESET: u16 = FLUSH_BATCH / 4;

        let barrier = Arc::new(Barrier::new(2));
        let worker = {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                for _ in 0..PRE_RESET {
                    record_alloc_with_size(CLASS, class_to_size(CLASS));
                }
                barrier.wait(); // pre-reset batch is pending
                barrier.wait(); // reset has completed
                flush_tls_stats();
                for _ in 0..POST_RESET {
                    record_alloc_with_size(CLASS, class_to_size(CLASS));
                }
                flush_tls_stats();
            })
        };

        barrier.wait();
        reset_bin_stats();
        barrier.wait();
        worker.join().expect("worker thread panicked");

        let snapshot = bin_snapshot(CLASS).expect("invariant: CLASS < NUM_SIZE_CLASSES");
        assert_eq!(
            snapshot.alloc_count,
            u64::from(POST_RESET),
            "post-reset total must exclude the {PRE_RESET} allocations pending on the worker"
        );
        assert_eq!(
            snapshot.requested_bytes,
            u64::from(POST_RESET) * u64::try_from(class_to_size(CLASS)).unwrap_or(u64::MAX),
        );
    }
}
