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
use core::time::Duration;
use mnemosyne_core::ReclaimedBytes;
use mnemosyne_core::options::load_purge_cadence;
use mnemosyne_core::quantity::Time;

use crate::control::run_decay_step;
use crate::events::{publish_decay_worker_exit, wait_for_decay_interval};
use crate::state::SPAWNED;

/// The current adaptive wait and the configured base it is measured against.
///
/// The two durations are the same type, so a positional pair could be swapped.
/// Naming them in this struct makes that swap a compile error at the call.
///
/// ```compile_fail
/// use core::time::Duration;
/// use mnemosyne_core::ReclaimedBytes;
/// use mnemosyne_decay::next_decay_interval;
/// let interval = Duration::from_millis(10);
/// let _ = next_decay_interval(interval, interval, ReclaimedBytes::new(0));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct DecayInterval {
    /// The wait the worker just slept.
    pub current: Duration,
    /// The configured purge cadence.
    pub base: Duration,
}

impl DecayInterval {
    /// Returns [`Self::current`] as an SI [`Time<f64>`] in seconds.
    #[must_use]
    #[inline]
    pub fn current_time(&self) -> Time<f64> {
        Time::from_base(self.current.as_secs_f64())
    }

    /// Returns [`Self::base`] as an SI [`Time<f64>`] in seconds.
    #[must_use]
    #[inline]
    pub fn base_time(&self) -> Time<f64> {
        Time::from_base(self.base.as_secs_f64())
    }

    /// Constructs a [`DecayInterval`] from SI [`Time<f64>`] values in seconds.
    ///
    /// Returns `None` if either value is negative, `NaN`, infinite, or outside
    /// the representable range of [`Duration`].
    #[must_use]
    #[inline]
    pub fn try_from_times(current: Time<f64>, base: Time<f64>) -> Option<Self> {
        let current = Duration::try_from_secs_f64(current.into_base()).ok()?;
        let base = Duration::try_from_secs_f64(base.into_base()).ok()?;
        Some(Self { current, base })
    }
}

/// Next adaptive wait after a step that reclaimed `freed` bytes.
///
/// The millisecond arithmetic is the historical `next_interval`: idle waits
/// double up to ten times the base, an active step (more than 1 MiB) halves
/// the wait down to a quarter of the base, and any other step returns to the
/// base. Values that fit in `u64` milliseconds are unchanged.
#[must_use]
pub fn next_decay_interval(interval: DecayInterval, freed: ReclaimedBytes) -> Duration {
    let current_ms = millis(interval.current);
    let base_ms = millis(interval.base);
    let freed = freed.get();
    let next_ms = if freed == 0 {
        current_ms.saturating_mul(2).min(base_ms.saturating_mul(10))
    } else if freed > ReclaimedBytes::SPEED_UP_THRESHOLD.get() {
        (current_ms / 2).max(1).max(base_ms / 4)
    } else {
        base_ms
    };
    Duration::from_millis(next_ms)
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Entry point for the background decay worker thread.
///
/// Runs until `MNEMOSYNE_PURGE_CADENCE_MS` is set to zero and the shutdown
/// handshake completes. Each iteration sleeps for the current adaptive
/// interval, then calls `decay_step` and adjusts the next interval based on
/// how many bytes were freed.
pub(super) fn decay_thread_loop(initial_cadence: Duration, worker_generation: usize) {
    let mut cadence = initial_cadence;
    let mut current_interval = cadence;

    loop {
        let base = load_purge_cadence();
        if base.is_zero() {
            // Shutdown handshake: release the SPAWNED claim, then re-check
            // if a new cadence was set concurrently and restart if so.
            let was_spawned = SPAWNED.swap(false, Ordering::AcqRel);
            debug_assert!(
                was_spawned,
                "decay purger exiting without holding the SPAWNED claim"
            );
            if !load_purge_cadence().is_zero()
                && SPAWNED
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                cadence = Duration::ZERO;
                continue;
            }
            break;
        }
        if base != cadence {
            cadence = base;
            current_interval = base;
        }
        if !wait_for_decay_interval(current_interval, cadence) {
            continue;
        }

        let warm = mnemosyne_core::options::load_decay_warm_segments();
        let freed = ReclaimedBytes::new(if warm > 0 {
            crate::control::run_decay_step_with_warm(warm)
        } else {
            run_decay_step()
        });

        current_interval = next_decay_interval(
            DecayInterval {
                current: current_interval,
                base,
            },
            freed,
        );
    }

    publish_decay_worker_exit(worker_generation);
}

#[cfg(test)]
mod tests {
    use super::{DecayInterval, next_decay_interval};
    use core::time::Duration;
    use mnemosyne_core::ReclaimedBytes;
    use mnemosyne_core::quantity::Time;

    fn next_ms(current: u64, base: u64, freed: usize) -> u64 {
        next_decay_interval(
            DecayInterval {
                current: Duration::from_millis(current),
                base: Duration::from_millis(base),
            },
            ReclaimedBytes::new(freed),
        )
        .as_millis() as u64
    }

    #[test]
    fn idle_backoff_respects_the_configured_cadence_and_relative_cap() {
        for base in [100, 500, 1_000, 5_000, 10_000, 60_000] {
            let mut current = base;
            for factor in [2, 4, 8, 10, 10] {
                current = next_ms(current, base, 0);
                assert_eq!(current, base * factor, "cadence {base} ms");
            }
        }
        assert_eq!(next_ms(u64::MAX - 1, u64::MAX, 0), u64::MAX);
    }

    #[test]
    fn active_decay_speeds_up_and_modest_progress_restores_the_base() {
        let active = ReclaimedBytes::SPEED_UP_THRESHOLD.get() + 1;
        assert_eq!(next_ms(10_000, 10_000, active), 5_000);
        assert_eq!(next_ms(2_500, 10_000, active), 2_500);
        assert_eq!(next_ms(1, 1, active), 1);
        assert_eq!(next_ms(20_000, 10_000, 1), 10_000);
    }

    #[test]
    fn decay_interval_round_trips_aequitas_time_including_sub_millisecond() {
        for interval in [
            DecayInterval {
                current: Duration::ZERO,
                base: Duration::ZERO,
            },
            DecayInterval {
                current: Duration::from_secs(10),
                base: Duration::from_millis(250),
            },
            DecayInterval {
                current: Duration::from_micros(250),
                base: Duration::from_nanos(500),
            },
        ] {
            assert_eq!(
                DecayInterval::try_from_times(interval.current_time(), interval.base_time()),
                Some(interval)
            );
        }
    }

    #[test]
    fn decay_interval_rejects_negative_nan_and_infinite_times() {
        let valid = Time::from_base(1.0);
        for invalid in [-0.001, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let bad = Time::from_base(invalid);
            assert_eq!(DecayInterval::try_from_times(bad, valid), None);
            assert_eq!(DecayInterval::try_from_times(valid, bad), None);
        }
    }
}
