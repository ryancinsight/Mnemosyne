//! Quiescent Unix `pthread_atfork` handlers for `mnemosyne-decay` and all
//! backend segment/orphan/huge pools.
//!
//! Global lock acquisition hierarchy (strictly ascending in `prepare`, exact
//! reverse in `parent`, async-signal-safe reset/unlock in `child`):
//! 0. `FORK_PREPARE_LOCK`
//! 1. `DECAY_SWEEP_LOCK`
//! 2. `DECAY_WAKE_EVENT` mutex (if initialized)
//! 3. `DECAY_EVENT` mutex (if initialized)
//! 4. `mnemosyne_arena::fork_prepare_all_pools()`

#[cfg(all(unix, not(miri)))]
mod unix {
    use crate::state::{
        DECAY_EVENT, DECAY_FINAL_EXIT_GENERATION, DECAY_SWEEP_LOCK, DECAY_WAKE_EVENT,
        DECAY_WORKER_GENERATION, FORK_PREPARE_LOCK, SPAWNED,
    };
    use core::cell::UnsafeCell;
    use core::sync::atomic::{AtomicU8, Ordering};
    use std::sync::{MutexGuard, PoisonError};

    type ForkGuards = (
        Option<MutexGuard<'static, bool>>,
        Option<MutexGuard<'static, ()>>,
    );

    struct ForkGuardsCell(UnsafeCell<ForkGuards>);

    // SAFETY: `FORK_GUARDS` is accessed exclusively while holding
    // `FORK_PREPARE_LOCK` (across `prepare` -> `parent`) or in the
    // single-threaded `fork_child` handler.
    unsafe impl Sync for ForkGuardsCell {}

    static FORK_GUARDS: ForkGuardsCell = ForkGuardsCell(UnsafeCell::new((None, None)));
    const ATFORK_UNREGISTERED: u8 = 0;
    const ATFORK_REGISTERING: u8 = 1;
    const ATFORK_REGISTERED: u8 = 2;
    static ATFORK_STATE: AtomicU8 = AtomicU8::new(ATFORK_UNREGISTERED);

    unsafe extern "C" {
        fn pthread_atfork(
            prepare: Option<extern "C" fn()>,
            parent: Option<extern "C" fn()>,
            child: Option<extern "C" fn()>,
        ) -> core::ffi::c_int;
    }

    extern "C" fn fork_prepare() {
        FORK_PREPARE_LOCK.lock_raw();
        DECAY_SWEEP_LOCK.lock_raw();

        let wake_ptr = DECAY_WAKE_EVENT.load(Ordering::Acquire);
        let wake_guard = if wake_ptr.is_null() {
            None
        } else {
            // SAFETY: non-null event box is never freed while live in parent.
            let (lock, _) = unsafe { &*wake_ptr };
            Some(lock.lock().unwrap_or_else(PoisonError::into_inner))
        };

        let event_ptr = DECAY_EVENT.load(Ordering::Acquire);
        let event_guard = if event_ptr.is_null() {
            None
        } else {
            // SAFETY: non-null event box is never freed while live in parent.
            let (lock, _) = unsafe { &*event_ptr };
            Some(lock.lock().unwrap_or_else(PoisonError::into_inner))
        };

        // SAFETY: `FORK_PREPARE_LOCK` exclusively guards `FORK_GUARDS`.
        unsafe {
            *FORK_GUARDS.0.get() = (wake_guard, event_guard);
        }

        // SAFETY: caller holds no pool lock (hierarchy level 4).
        unsafe {
            mnemosyne_arena::fork_prepare_all_pools();
        }
    }

    extern "C" fn fork_parent() {
        // SAFETY: matching release for `fork_prepare_all_pools`.
        unsafe {
            mnemosyne_arena::fork_release_all_pools();
        }

        // SAFETY: `FORK_PREPARE_LOCK` is held across `prepare` -> `parent`.
        let (wake_guard, event_guard) = unsafe {
            let slot = &mut *FORK_GUARDS.0.get();
            (slot.0.take(), slot.1.take())
        };
        drop(event_guard);
        drop(wake_guard);

        // SAFETY: acquired by `fork_prepare` in this thread.
        unsafe {
            DECAY_SWEEP_LOCK.unlock_raw();
            FORK_PREPARE_LOCK.unlock_raw();
        }
    }

    extern "C" fn fork_child() {
        // Async-signal-safe only: no allocation, no parent pthread_mutex_unlock,
        // no `MutexGuard::drop`.
        // SAFETY: matching reset and release in child for pools prepared by `prepare`.
        unsafe {
            mnemosyne_arena::fork_child_release_all_pools();
        }

        // Forget parent `MutexGuard`s without unlocking parent pthread mutexes.
        // SAFETY: child is single-threaded here; overwriting with `(None, None)`
        // avoids running `MutexGuard::drop`.
        unsafe {
            core::ptr::write(FORK_GUARDS.0.get(), (None, None));
        }

        DECAY_EVENT.store(core::ptr::null_mut(), Ordering::Release);
        DECAY_WAKE_EVENT.store(core::ptr::null_mut(), Ordering::Release);
        SPAWNED.store(false, Ordering::Release);
        DECAY_FINAL_EXIT_GENERATION.store(
            DECAY_WORKER_GENERATION.load(Ordering::Acquire),
            Ordering::Release,
        );

        // SAFETY: acquired by `fork_prepare` prior to `fork()`.
        unsafe {
            DECAY_SWEEP_LOCK.unlock_raw();
            FORK_PREPARE_LOCK.unlock_raw();
        }
    }

    pub(crate) fn register_once() {
        loop {
            match ATFORK_STATE.load(Ordering::Acquire) {
                ATFORK_REGISTERED => return,
                ATFORK_REGISTERING => {
                    core::hint::spin_loop();
                }
                _ => {
                    if ATFORK_STATE
                        .compare_exchange(
                            ATFORK_UNREGISTERED,
                            ATFORK_REGISTERING,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        // SAFETY: registers static `extern "C"` handlers obeying the
                        // strict lock order and async-signal-safe child reset contract.
                        let rc = unsafe {
                            pthread_atfork(Some(fork_prepare), Some(fork_parent), Some(fork_child))
                        };
                        let next_state = if rc == 0 {
                            ATFORK_REGISTERED
                        } else {
                            ATFORK_UNREGISTERED
                        };
                        ATFORK_STATE.store(next_state, Ordering::Release);
                        return;
                    }
                }
            }
        }
    }
}

/// Registers quiescent `pthread_atfork` handlers once on Unix (non-Miri).
///
/// Idempotent and a no-op on non-Unix targets and under Miri.
pub fn register_fork_handlers() {
    #[cfg(all(unix, not(miri)))]
    unix::register_once();
}
