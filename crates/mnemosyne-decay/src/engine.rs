//! Background decay thread loop with adaptive interval.
//!
//! `decay_thread_loop` runs on the dedicated `mnemosyne-decay` thread. It
//! alternates between sleeping for an adaptive interval and executing one
//! [`decay_step`][super::decay_step]. The interval doubles when a step
//! releases nothing (idle backing-off) and halves when a step releases more
//! than [`ADAPTIVE_SPEED_UP_THRESHOLD`] bytes (active). The configured
//! `MNEMOSYNE_PURGE_CADENCE_MS` acts as the steady-state target, clamped to
//! `[base/4, base*10]` so adaptation never escapes the operator's intent by
//! more than one order of magnitude.

use core::sync::atomic::Ordering;
use mnemosyne_core::options::PURGE_CADENCE_MS;

use crate::control::run_decay_step;
use crate::events::{publish_decay_worker_exit, wait_for_decay_interval};
use crate::state::SPAWNED;

/// If a step releases more than this many bytes, the interval is halved.
const ADAPTIVE_SPEED_UP_THRESHOLD: usize = 1 << 20; // 1 MiB

/// Entry point for the background decay worker thread.
///
/// Runs until `MNEMOSYNE_PURGE_CADENCE_MS` is set to zero and the shutdown
/// handshake completes. Each iteration sleeps for the current adaptive
/// interval, then calls `decay_step` and adjusts the next interval based on
/// how many bytes were freed.
pub(super) fn decay_thread_loop(initial_cadence: usize, worker_generation: usize) {
    let mut cadence = initial_cadence;
    let mut current_interval = cadence as u64;

    loop {
        let base = PURGE_CADENCE_MS.load(Ordering::Acquire);
        if base == 0 {
            // Shutdown handshake: release the SPAWNED claim, then re-check
            // if a new cadence was set concurrently and restart if so.
            let was_spawned = SPAWNED.swap(false, Ordering::AcqRel);
            debug_assert!(
                was_spawned,
                "decay purger exiting without holding the SPAWNED claim"
            );
            if PURGE_CADENCE_MS.load(Ordering::Acquire) != 0
                && SPAWNED
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                cadence = 0;
                continue;
            }
            break;
        }
        if base != cadence {
            cadence = base;
            current_interval = base as u64;
        }
        if !wait_for_decay_interval(current_interval, cadence) {
            continue;
        }

        let freed = run_decay_step();

        current_interval = next_interval(current_interval, base as u64, freed);
    }

    publish_decay_worker_exit(worker_generation);
}

fn next_interval(current_ms: u64, base_ms: u64, freed: usize) -> u64 {
    if freed == 0 {
        current_ms.saturating_mul(2).min(base_ms.saturating_mul(10))
    } else if freed > ADAPTIVE_SPEED_UP_THRESHOLD {
        (current_ms / 2).max(1).max(base_ms / 4)
    } else {
        base_ms
    }
}

#[cfg(test)]
mod tests {
    use super::{ADAPTIVE_SPEED_UP_THRESHOLD, next_interval};

    #[test]
    fn idle_backoff_respects_the_configured_cadence_and_relative_cap() {
        for base in [100, 500, 1_000, 5_000, 10_000, 60_000] {
            let mut current = base;
            for factor in [2, 4, 8, 10, 10] {
                current = next_interval(current, base, 0);
                assert_eq!(current, base * factor, "cadence {base} ms");
            }
        }
        assert_eq!(next_interval(u64::MAX - 1, u64::MAX, 0), u64::MAX);
    }

    #[test]
    fn active_decay_speeds_up_and_modest_progress_restores_the_base() {
        let active = ADAPTIVE_SPEED_UP_THRESHOLD + 1;
        assert_eq!(next_interval(10_000, 10_000, active), 5_000);
        assert_eq!(next_interval(2_500, 10_000, active), 2_500);
        assert_eq!(next_interval(1, 1, active), 1);
        assert_eq!(next_interval(20_000, 10_000, 1), 10_000);
    }
}
