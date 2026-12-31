//! Public decay API: engine spawn, immediate-step requests, generation
//! observation, and one-shot sweeps.

use core::sync::atomic::Ordering;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::options::load_purge_cadence;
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
        // Increment ACTIVE_WORKERS under DECAY_EVENT's lock BEFORE spawning so
        // `wait_for_decay_shutdown` can never observe 0 while a worker exists.
        {
            let (lock, _) = decay_step_event();
            let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            crate::state::ACTIVE_WORKERS.fetch_add(1, Ordering::AcqRel);
        }
        let spawned = thread::Builder::new()
            .name("mnemosyne-decay".to_string())
            .spawn(move || {
                crate::engine::decay_thread_loop(cadence, worker_generation);
            });
        // This runs from options initialisation inside the first allocation,
        // where a panic would unwind out of `GlobalAlloc`. Background decay is
        // an optimisation: without a worker, segments are still reclaimed on
        // explicit purges. Release the claim the way a worker does on exit:
        // clear `SPAWNED`, then decrement `ACTIVE_WORKERS` so waiters unblock.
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

pub(super) fn run_decay_step() -> usize {
    let released = decay_step_for_backend::<mnemosyne_backend::MemoryBackendWrapper>();
    #[cfg(feature = "cuda")]
    let released = released
        .saturating_add(decay_step_for_backend::<
            mnemosyne_backend::CudaUnifiedBackend,
        >())
        .saturating_add(decay_step_for_backend::<mnemosyne_backend::CudaDeviceBackend>())
        .saturating_add(decay_step_for_backend::<mnemosyne_backend::CudaHbmBackend>())
        .saturating_add(decay_step_for_backend::<mnemosyne_backend::CudaGddrBackend>())
        .saturating_add(decay_step_for_backend::<
            mnemosyne_backend::CudaHostPinnedBackend,
        >());
    publish_decay_step();
    released
}

fn decay_step_for_backend<B: HasSegmentPool>() -> usize {
    let released = crate::orphan::drain_orphan_pool::<B>();
    // SAFETY: maintenance step only touches backend-owned retained segments
    // for B. No caller-provided pointers are involved.
    released.saturating_add(unsafe { mnemosyne_arena::purge_segment_pool_counted::<B>() })
}

#[cfg(test)]
mod tests {
    use super::run_decay_step;
    use mnemosyne_arena::{HasSegmentPool, SEGMENT_MAPPING_SIZE, allocate_segment};
    use mnemosyne_backend::MemoryBackendWrapper;

    #[test]
    fn counts_only_successful_releases_from_the_sweep() {
        assert_eq!(run_decay_step(), 0);
        // Seed the pool directly so the sweep has work even when retention
        // defaults to zero under Miri.
        // SAFETY: The fresh segment is initialized and exclusively owned.
        // Pushing it transfers ownership to the same backend's pool.
        unsafe {
            let segment = allocate_segment::<MemoryBackendWrapper>().expect("test segment");
            MemoryBackendWrapper::global_segment_pool().push_unbounded(segment);
        }
        assert_eq!(run_decay_step(), SEGMENT_MAPPING_SIZE);
        assert_eq!(run_decay_step(), 0);
    }
}
