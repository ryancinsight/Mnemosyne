//! Public decay API: engine spawn, immediate-step requests, generation
//! observation, and one-shot sweeps.

use core::sync::atomic::Ordering;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::options::load_purge_cadence;
use mnemosyne_core::{AllocPolicy, ReclaimedBytes, ShardWakeMask, WakeEvent};
use std::thread;
use std::time::Duration;

use crate::events::{
    decay_step_event, notify_decay_configuration, publish_decay_step, wake_decay_worker,
};
use crate::state::{
    DECAY_STEP_GENERATION, DECAY_WORKER_GENERATION, SPAWNED, decay_shutdown_published,
};

/// Triggers background decay thread initialization.
///
/// Lazily spawns a background worker thread on options initialization if
/// `MNEMOSYNE_PURGE_CADENCE_MS` is non-zero. Notifies a running worker of
/// a cadence change, including shutdown.
pub fn init_decay_engine() {
    crate::fork::register_fork_handlers();
    notify_decay_configuration();
    let cadence = load_purge_cadence();
    if cadence.is_zero() {
        return;
    }

    // Unconditional AcqRel RMW (no plain-load fast path): every spawn attempt
    // and the purger's shutdown handshake then meet on SPAWNED's single
    // modification order, carrying the caller's preceding PURGE_CADENCE_MS
    // store into the dying thread's re-check. A plain `load` fast path could
    // skip the spawn without creating that edge and lose the cadence store.
    if !cadence.is_zero() && !SPAWNED.swap(true, Ordering::AcqRel) {
        let worker_generation = DECAY_WORKER_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        let spawned = thread::Builder::new()
            .name("mnemosyne-decay".to_string())
            .spawn(move || {
                crate::engine::decay_thread_loop(cadence, worker_generation);
            });
        // This runs from options initialisation inside the first allocation,
        // where a panic would unwind out of `GlobalAlloc`. Background decay is
        // an optimisation: without a worker, segments are still reclaimed on
        // explicit purges. Release the claim the way a worker does on exit:
        // clear `SPAWNED`, then publish this generation's final exit so
        // shutdown waiters do not block on a worker that never ran. The next
        // cadence change retries the spawn.
        if spawned.is_err() {
            SPAWNED.store(false, Ordering::Release);
            crate::events::publish_decay_worker_exit(worker_generation);
        }
    }
}

/// Requests one immediate background decay sweep.
///
/// Requests are coalesced while the worker is asleep. If no worker is active,
/// the request remains pending until the next worker starts, which keeps a
/// configuration change from losing a requested sweep during the restart
/// handshake. The request does not run a sweep synchronously; observe its
/// completion with [`wait_for_decay_step`].
pub fn request_decay_step() {
    wake_decay_worker();
}

/// Returns the number of completed decay sweeps observed by this process.
#[must_use]
pub fn decay_step_generation() -> usize {
    DECAY_STEP_GENERATION.load(Ordering::Acquire)
}

/// Waits for a decay sweep after a previously observed generation.
///
/// A `false` result means the supplied timeout elapsed before a later
/// generation was observed.
#[must_use]
pub fn wait_for_decay_step(previous: usize, timeout: Duration) -> bool {
    let (lock, event) = decay_step_event();
    let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    let (_guard, _timeout) = event
        .wait_timeout_while(guard, timeout, |_| {
            DECAY_STEP_GENERATION.load(Ordering::Acquire) <= previous
        })
        .unwrap_or_else(|p| p.into_inner());
    DECAY_STEP_GENERATION.load(Ordering::Acquire) > previous
}

/// Waits for the background worker to stop after cadence reaches zero.
///
/// A `true` result means no decay worker is active and the current worker
/// generation has published its final exit. A `false` result means the
/// supplied timeout elapsed before that publication.
#[must_use]
pub fn wait_for_decay_shutdown(timeout: Duration) -> bool {
    let (lock, event) = decay_step_event();
    let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    let (_guard, _timeout) = event
        .wait_timeout_while(guard, timeout, |_| !decay_shutdown_published())
        .unwrap_or_else(|p| p.into_inner());
    decay_shutdown_published()
}

/// Executes a single decay cycle across all active memory backends.
///
/// Sweeps the global orphan pool for each backend, draining cross-thread
/// frees in idle segments and releasing them back to the OS if empty. Also
/// purges the global segment pool to drop retained free mappings.
///
/// # Closed-set invariant
///
/// This list must name every backend whose segment/orphan pools production
/// code can populate. A new backend gaining a `LocalAllocatorSelector` impl
/// **must** be added here, or its orphaned segments and retained mappings are
/// never reclaimed. `DefaultBackend` is intentionally absent: it has no
/// production selector impl and its pools stay empty. CUDA backends join the
/// closed set when the opt-in `cuda` feature is enabled.
pub fn decay_step() {
    run_decay_step();
}

/// Executes a two-tier decay cycle across all active memory backends, keeping
/// up to `warm_threshold` segments warm per backend with their physical backing
/// dropped via `page_reset` (when supported) and unmapping the rest plus cached
/// huge blocks.
pub fn decay_step_with_warm(warm_threshold: usize) -> ReclaimedBytes {
    ReclaimedBytes::new(run_decay_step_with_warm(warm_threshold))
}

/// Executes a two-tier decay cycle using `P::SEGMENT_POOL_WARM_THRESHOLD`.
pub fn decay_step_for_policy<P: AllocPolicy>() -> ReclaimedBytes {
    decay_step_with_warm(P::SEGMENT_POOL_WARM_THRESHOLD)
}

/// Executes a policy-aware decay step only when `wake` carries a reclamation
/// event.
///
/// Uses [`ShardWakeMask::take_events`] so pending size-class wake bits stay
/// intact. [`WakeEvent::DomainPressureHigh`] escalates to a full purge
/// (`warm_threshold = 0`); [`WakeEvent::DecayDue`] and
/// [`WakeEvent::OrphanAvailable`] run [`decay_step_for_policy`].
pub fn decay_step_if_signaled<P: AllocPolicy>(wake: &ShardWakeMask) -> Option<ReclaimedBytes> {
    if !wake.has_pending() {
        return None;
    }
    let events = wake.take_events();
    if events.has_event(WakeEvent::DomainPressureHigh) {
        Some(decay_step_with_warm(0))
    } else if events.has_event(WakeEvent::DecayDue) || events.has_event(WakeEvent::OrphanAvailable)
    {
        Some(decay_step_for_policy::<P>())
    } else {
        None
    }
}

pub(super) fn run_decay_step() -> usize {
    run_decay_sweep::<false, true>(0).0
}

pub(super) fn run_decay_step_with_warm(warm_threshold: usize) -> usize {
    run_decay_sweep::<true, true>(warm_threshold).0
}

pub(super) fn run_full_maintenance(warm_threshold: usize) -> (usize, usize) {
    run_decay_sweep::<true, true>(warm_threshold)
}

pub(super) fn run_orphan_sweep() -> (usize, usize) {
    run_decay_sweep::<false, false>(0)
}

fn run_decay_sweep<const TWO_TIER: bool, const SWEEP_POOLS: bool>(
    warm_threshold: usize,
) -> (usize, usize) {
    // Lock hierarchy level 1 (`DECAY_SWEEP_LOCK`) acquired strictly before
    // `DECAY_EVENT` (level 3) and pool locks (level 4).
    let _sweep_guard = crate::state::DECAY_SWEEP_LOCK.lock();
    let total =
        decay_step_for_backend::<mnemosyne_backend::MemoryBackendWrapper, TWO_TIER, SWEEP_POOLS>(
            warm_threshold,
        );
    #[cfg(feature = "cuda")]
    let total = {
        let mut total = total;
        for step in [
            decay_step_for_backend::<mnemosyne_backend::CudaUnifiedBackend, TWO_TIER, SWEEP_POOLS>(
                warm_threshold,
            ),
            decay_step_for_backend::<mnemosyne_backend::CudaDeviceBackend, TWO_TIER, SWEEP_POOLS>(
                warm_threshold,
            ),
            decay_step_for_backend::<mnemosyne_backend::CudaHbmBackend, TWO_TIER, SWEEP_POOLS>(
                warm_threshold,
            ),
            decay_step_for_backend::<mnemosyne_backend::CudaGddrBackend, TWO_TIER, SWEEP_POOLS>(
                warm_threshold,
            ),
            decay_step_for_backend::<mnemosyne_backend::CudaHostPinnedBackend, TWO_TIER, SWEEP_POOLS>(
                warm_threshold,
            ),
        ] {
            total.0 = total.0.saturating_add(step.0);
            total.1 = total.1.saturating_add(step.1);
        }
        total
    };
    publish_decay_step();
    total
}

fn decay_step_for_backend<B: HasSegmentPool, const TWO_TIER: bool, const SWEEP_POOLS: bool>(
    warm_threshold: usize,
) -> (usize, usize) {
    let orphan = crate::orphan::drain_orphan_pool_detailed::<B>();
    let reclaimed = if !SWEEP_POOLS {
        0
    } else if TWO_TIER {
        // SAFETY: maintenance step only touches backend-owned retained segments
        // for B. No caller-provided pointers are involved.
        unsafe { mnemosyne_arena::decay_two_tier_segment_pool::<B>(warm_threshold) }
    } else {
        // SAFETY: maintenance step only touches backend-owned retained segments
        // for B. No caller-provided pointers are involved.
        unsafe { mnemosyne_arena::purge_segment_pool_counted::<B>() }
    };
    (
        orphan.released_bytes.saturating_add(reclaimed),
        orphan.reset_pages,
    )
}

#[cfg(test)]
mod tests {
    use super::{decay_step_if_signaled, decay_step_with_warm, run_decay_step};
    use mnemosyne_arena::{HasSegmentPool, SEGMENT_MAPPING_SIZE, allocate_segment};
    use mnemosyne_backend::MemoryBackendWrapper;
    use mnemosyne_core::{
        MemoryBackend, ReclaimedBytes, ShardWakeMask, SizeClass, StandardPolicy, WakeEvent,
    };
    use std::sync::{Mutex, PoisonError};

    static TEST_POOL_LOCK: Mutex<()> = Mutex::new(());

    fn seed_segments(count: usize) {
        let mut segments = std::vec::Vec::with_capacity(count);
        for _ in 0..count {
            // SAFETY: Each fresh segment is initialized and exclusively owned.
            let segment =
                unsafe { allocate_segment::<MemoryBackendWrapper>() }.expect("test segment");
            segments.push(segment);
        }
        for segment in segments {
            // SAFETY: Ownership of each distinct segment transfers to the pool.
            unsafe {
                MemoryBackendWrapper::global_segment_pool().push_unbounded(segment);
            }
        }
    }

    struct RestoreReservationArena(bool);

    impl RestoreReservationArena {
        fn set(enabled: bool) -> Self {
            let prev = mnemosyne_core::options::load_use_reservation_arena();
            mnemosyne_core::options::store_use_reservation_arena(enabled);
            Self(prev)
        }
    }

    impl Drop for RestoreReservationArena {
        fn drop(&mut self) {
            mnemosyne_core::options::store_use_reservation_arena(self.0);
        }
    }

    #[test]
    fn counts_only_successful_releases_from_the_sweep() {
        let _guard = TEST_POOL_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _arena = RestoreReservationArena::set(false);
        assert_eq!(run_decay_step(), 0);
        // Seed the pool directly so the sweep has work even when retention
        // defaults to zero under Miri.
        seed_segments(1);
        assert_eq!(run_decay_step(), SEGMENT_MAPPING_SIZE);
        assert_eq!(run_decay_step(), 0);
    }

    #[test]
    fn decay_step_with_warm_retains_threshold_and_unmaps_excess() {
        let _guard = TEST_POOL_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _arena = RestoreReservationArena::set(false);
        let _ = run_decay_step();
        let pool = MemoryBackendWrapper::global_segment_pool();
        let resets_before = pool.reset_segments_count();

        seed_segments(4);
        assert_eq!(
            decay_step_with_warm(2),
            ReclaimedBytes::new(2 * SEGMENT_MAPPING_SIZE)
        );
        assert_eq!(pool.retained_count(), 2);
        if MemoryBackendWrapper::SUPPORTS_PAGE_RESET && !cfg!(miri) {
            assert!(pool.reset_segments_count() >= resets_before + 2);
        }

        assert_eq!(run_decay_step(), 2 * SEGMENT_MAPPING_SIZE);
        assert_eq!(pool.retained_count(), 0);
    }

    #[test]
    fn decay_step_with_reservation_arena_reclaims_full_chunk_when_empty() {
        if !MemoryBackendWrapper::SUPPORTS_RESERVATION_ARENA || cfg!(miri) {
            return;
        }
        let _guard = TEST_POOL_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _arena = RestoreReservationArena::set(true);
        let _ = run_decay_step();
        let pool = MemoryBackendWrapper::global_segment_pool();
        let purged_before = pool.purged_count();

        seed_segments(2);
        let expected_chunk_bytes = (mnemosyne_arena::DEFAULT_RESERVATION_SLOTS + 1)
            * mnemosyne_core::constants::SEGMENT_SIZE;
        let reclaimed = run_decay_step();
        assert_eq!(pool.retained_count(), 0);
        assert!(
            reclaimed >= expected_chunk_bytes,
            "expected full chunk reclaim >= {expected_chunk_bytes}, got {reclaimed}"
        );
        assert!(pool.purged_count() >= purged_before + 2);
    }

    #[test]
    fn decay_step_if_signaled_respects_events_and_preserves_class_bits() {
        let _guard = TEST_POOL_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _arena = RestoreReservationArena::set(false);
        let _ = run_decay_step();
        let pool = MemoryBackendWrapper::global_segment_pool();
        let wake = ShardWakeMask::new();
        let c0 = SizeClass::from_index(0).expect("size class 0 exists");

        assert_eq!(decay_step_if_signaled::<StandardPolicy>(&wake), None);

        let _ = wake.signal_class(c0);
        let _ = wake.signal_event(WakeEvent::DeviceFenceReady);
        assert_eq!(decay_step_if_signaled::<StandardPolicy>(&wake), None);
        assert!(wake.has_pending());

        seed_segments(5);
        let _ = wake.signal_event(WakeEvent::DecayDue);
        assert_eq!(
            decay_step_if_signaled::<StandardPolicy>(&wake),
            Some(ReclaimedBytes::new(SEGMENT_MAPPING_SIZE))
        );
        assert_eq!(pool.retained_count(), 4);
        assert!(wake.take_all().has_class(c0));

        let _ = wake.signal_class(c0);
        let _ = wake.signal_event(WakeEvent::DomainPressureHigh);
        let _ = wake.signal_event(WakeEvent::DecayDue);
        assert_eq!(
            decay_step_if_signaled::<StandardPolicy>(&wake),
            Some(ReclaimedBytes::new(4 * SEGMENT_MAPPING_SIZE))
        );
        assert_eq!(pool.retained_count(), 0);
        assert!(wake.take_all().has_class(c0));

        let _ = run_decay_step();
    }
}
