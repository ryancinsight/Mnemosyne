//! Event primitives driving the background decay worker.
//!
//! Two lazily initialized `AtomicPtr<(Mutex, Condvar)>` pairs coordinate the
//! decay lifecycle and can be reset atomically in a post-`fork()` child without
//! touching parent `pthread_mutex_t`/`pthread_cond_t` state:
//!
//! - **`DECAY_EVENT`** — signals completed sweeps and worker shutdown to
//!   external observers ([`wait_for_decay_step`][super::wait_for_decay_step],
//!   [`wait_for_decay_shutdown`][super::wait_for_decay_shutdown]).
//! - **`DECAY_WAKE_EVENT`** — wakes the worker thread out of its sleep when an
//!   immediate sweep is requested ([`super::request_decay_step`]).

use core::sync::atomic::{AtomicPtr, Ordering};
use mnemosyne_core::options::load_purge_cadence;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::state::{
    DECAY_EVENT, DECAY_FINAL_EXIT_GENERATION, DECAY_STEP_GENERATION, DECAY_WAKE_EVENT,
};

fn get_or_init_event<T>(slot: &AtomicPtr<T>, init: fn() -> T) -> &'static T {
    let ptr = slot.load(Ordering::Acquire);
    if !ptr.is_null() {
        // SAFETY: once installed via CAS, event boxes are never freed in the
        // process that reads them (and `fork_child` resets `slot` to null
        // while all threads are quiesced in the child).
        return unsafe { &*ptr };
    }
    let candidate = Box::into_raw(Box::new(init()));
    match slot.compare_exchange(
        core::ptr::null_mut(),
        candidate,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => {
            // SAFETY: `candidate` was just installed and is permanently leaked
            // for the lifetime of this process.
            unsafe { &*candidate }
        }
        Err(existing) => {
            // SAFETY: `candidate` lost the CAS and was never published.
            unsafe { drop(Box::from_raw(candidate)) };
            // SAFETY: `existing` is the non-null published event box.
            unsafe { &*existing }
        }
    }
}

/// Returns the shared (Mutex, Condvar) used for step and shutdown signals.
pub(super) fn decay_step_event() -> &'static (Mutex<()>, Condvar) {
    get_or_init_event(&DECAY_EVENT, || (Mutex::new(()), Condvar::new()))
}

/// Returns the shared (Mutex<bool>, Condvar) used for worker wake-ups.
pub(super) fn decay_wake_event() -> &'static (Mutex<bool>, Condvar) {
    get_or_init_event(&DECAY_WAKE_EVENT, || (Mutex::new(false), Condvar::new()))
}

/// Signals the background worker to wake from its timed sleep immediately.
///
/// Requests are coalesced: if the worker is already awake the boolean flag
/// is set for the next sleep instead of queuing a second wake.
pub(super) fn wake_decay_worker() {
    let (lock, event) = decay_wake_event();
    let mut wake_requested = lock.lock().unwrap_or_else(|p| p.into_inner());
    *wake_requested = true;
    event.notify_one();
}

pub(super) fn notify_decay_configuration() {
    let ptr = DECAY_WAKE_EVENT.load(Ordering::Acquire);
    if !ptr.is_null() {
        // SAFETY: non-null published event box (never freed outside fork reset).
        let (lock, event) = unsafe { &*ptr };
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        event.notify_one();
    }
}

/// Returns false on reconfiguration, preserving an explicit sweep request
/// for the worker that runs under the new cadence.
pub(super) fn wait_for_decay_interval(interval: Duration, cadence: Duration) -> bool {
    let (lock, event) = decay_wake_event();
    let wake_requested = lock.lock().unwrap_or_else(|p| p.into_inner());
    let (mut wake_requested, _timeout) = event
        .wait_timeout_while(wake_requested, interval, |requested| {
            !*requested && load_purge_cadence() == cadence
        })
        .unwrap_or_else(|p| p.into_inner());
    if load_purge_cadence() != cadence {
        false
    } else {
        *wake_requested = false;
        true
    }
}

/// Increments the step generation counter and wakes step-waiters.
pub(super) fn publish_decay_step() {
    let (lock, event) = decay_step_event();
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    DECAY_STEP_GENERATION.fetch_add(1, Ordering::Release);
    event.notify_all();
}

/// Records the final exit of the worker at `worker_generation` and wakes shutdown-waiters.
pub(super) fn publish_decay_worker_exit(worker_generation: usize) {
    let (lock, event) = decay_step_event();
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    DECAY_FINAL_EXIT_GENERATION.fetch_max(worker_generation, Ordering::Release);
    event.notify_all();
}
