//! Process-global decay state: the spawn/generation counters, the fork-safe
//! spinlocks, and the resettable `AtomicPtr` condition-variable pairs.

use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

/// Minimal non-allocating spinlock used to quiesce background decay sweeps and
/// serialize `pthread_atfork` preparation.
pub(crate) struct DecaySpinLock {
    held: AtomicBool,
}

impl DecaySpinLock {
    const SPINS_BEFORE_YIELD: usize = 64;

    pub(crate) const fn new() -> Self {
        Self {
            held: AtomicBool::new(false),
        }
    }

    #[inline]
    pub(crate) fn lock_raw(&self) {
        let mut spins = 0usize;
        loop {
            if self
                .held
                .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return;
            }
            while self.held.load(Ordering::Relaxed) {
                core::hint::spin_loop();
                spins += 1;
                if spins == Self::SPINS_BEFORE_YIELD {
                    std::thread::yield_now();
                    spins = 0;
                }
            }
        }
    }

    #[inline]
    pub(crate) fn lock(&self) -> DecaySpinGuard<'_> {
        self.lock_raw();
        DecaySpinGuard(self)
    }

    /// Releases a lock acquired via [`Self::lock_raw`].
    ///
    /// # Safety
    ///
    /// Caller must hold this lock (in the parent or across `fork` in the child).
    #[inline(always)]
    pub(crate) unsafe fn unlock_raw(&self) {
        self.held.store(false, Ordering::Release);
    }
}

pub(crate) struct DecaySpinGuard<'a>(&'a DecaySpinLock);

impl Drop for DecaySpinGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: this guard exclusively holds the spinlock.
        unsafe { self.0.unlock_raw() };
    }
}

/// Whether a decay worker thread has been spawned.
pub(crate) static SPAWNED: AtomicBool = AtomicBool::new(false);
/// Generation of the most recently spawned worker.
pub(crate) static DECAY_WORKER_GENERATION: AtomicUsize = AtomicUsize::new(0);
/// Generation whose worker has published its final exit.
pub(crate) static DECAY_FINAL_EXIT_GENERATION: AtomicUsize = AtomicUsize::new(0);
/// Number of completed decay sweeps observed by this process.
pub(crate) static DECAY_STEP_GENERATION: AtomicUsize = AtomicUsize::new(0);
/// Serializes concurrent `pthread_atfork` preparation (lock hierarchy level 0).
#[cfg(all(unix, not(miri)))]
pub(crate) static FORK_PREPARE_LOCK: DecaySpinLock = DecaySpinLock::new();
/// Held around `run_decay_sweep` (lock hierarchy level 1).
pub(crate) static DECAY_SWEEP_LOCK: DecaySpinLock = DecaySpinLock::new();
/// Step/shutdown signal shared with external observers (lock hierarchy level 3).
/// Reset to null via atomic store in the child after `fork()`.
pub(crate) static DECAY_EVENT: AtomicPtr<(Mutex<()>, Condvar)> =
    AtomicPtr::new(core::ptr::null_mut());
/// Immediate-sweep wake signal shared with the worker (lock hierarchy level 2).
/// Reset to null via atomic store in the child after `fork()`.
pub(crate) static DECAY_WAKE_EVENT: AtomicPtr<(Mutex<bool>, Condvar)> =
    AtomicPtr::new(core::ptr::null_mut());

/// Returns whether the current worker generation has published its final exit.
pub(crate) fn decay_shutdown_published() -> bool {
    let worker_generation = DECAY_WORKER_GENERATION.load(Ordering::Acquire);
    let final_exit_generation = DECAY_FINAL_EXIT_GENERATION.load(Ordering::Acquire);
    !SPAWNED.load(Ordering::Acquire) && final_exit_generation >= worker_generation
}
