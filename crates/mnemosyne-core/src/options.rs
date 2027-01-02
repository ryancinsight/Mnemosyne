//! Global thread-safe runtime configuration options.
//!
//! These options are populated once at startup from environment variables
//! and accessed via relaxed atomic reads throughout the allocator.

use core::sync::atomic::{AtomicBool, AtomicUsize};
use core::time::Duration;

/// The maximum number of segments retained in the global segment pool.
pub static MAX_RETAINED_SEGMENTS: AtomicUsize = AtomicUsize::new(default_max_retained_segments());

const fn default_max_retained_segments() -> usize {
    // Miri reports intentionally retained process-global cache mappings as
    // leaks. Zero retention keeps Miri's ownership/leak evidence focused on
    // live allocations while leaving production's bounded cache unchanged.
    if cfg!(miri) {
        0
    } else {
        crate::constants::MAX_RETAINED_SEGMENTS_LIMIT
    }
}

/// Whether the advisory huge page hint (`MADV_HUGEPAGE`) is enabled on Linux.
pub static ENABLE_HUGEPAGE_HINT: AtomicBool = AtomicBool::new(true);

/// Milliseconds of the purge cadence.
///
/// Private storage for [`load_purge_cadence`] / [`store_purge_cadence`]. The
/// public value is a [`Duration`]; the atomic keeps the integer millisecond
/// the decay worker already compared. Zero disables background decay.
static PURGE_CADENCE_MILLIS: AtomicUsize = AtomicUsize::new(0);

/// The largest millisecond count `Duration::from_millis` round-trips through
/// a `usize` on this target.
const MAX_CADENCE_MILLIS: u128 = usize::MAX as u128;

/// Loads the background purge cadence.
///
/// Zero means background decay is off.
#[inline]
#[must_use]
pub fn load_purge_cadence() -> Duration {
    Duration::from_millis(PURGE_CADENCE_MILLIS.load(core::sync::atomic::Ordering::Acquire) as u64)
}

/// Whole milliseconds stored for `cadence`.
///
/// The atomic holds an integer millisecond count. A non-zero duration rounds
/// up to the next millisecond, so a sub-millisecond cadence stays enabled
/// (`Duration::from_micros(500)` is 1 ms) and `1.9 ms` is 2 ms. Zero stays
/// zero and disables background decay. A count above `usize::MAX` saturates.
fn cadence_millis(cadence: Duration) -> usize {
    let nanos = cadence.as_nanos();
    if nanos == 0 {
        return 0;
    }
    let millis = nanos.div_ceil(1_000_000).min(MAX_CADENCE_MILLIS);
    millis as usize
}

/// Stores the background purge cadence.
///
/// See `cadence_millis` for the rounding. Every whole-millisecond value
/// that previously fit in the `usize` option round-trips unchanged.
#[inline]
pub fn store_purge_cadence(cadence: Duration) {
    PURGE_CADENCE_MILLIS.store(
        cadence_millis(cadence),
        core::sync::atomic::Ordering::Release,
    );
}

/// Runtime configuration options for the Mnemosyne allocator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct MnemosyneOptions {
    /// Free segments the pool keeps for reuse before purging the rest back to
    /// the OS; clamped at set time to `MAX_RETAINED_SEGMENTS_LIMIT`.
    pub max_retained_segments: usize,
    /// Background purge cadence.
    ///
    /// Stored as whole milliseconds, rounded up. Any non-zero duration is
    /// therefore at least 1 ms, and only zero disables background decay,
    /// leaving purges to the allocation path.
    pub purge_cadence: Duration,
    /// Whether segment mappings advise the kernel to back them with huge
    /// pages (`MADV_HUGEPAGE`); a hint only, honored on Linux.
    pub enable_hugepage_hint: bool,
}

impl MnemosyneOptions {
    /// Returns `self` with [`Self::max_retained_segments`] set to `segments`.
    ///
    /// The value is clamped when [`set_options`] applies it, not here.
    #[must_use]
    #[inline]
    pub const fn with_max_retained_segments(mut self, segments: usize) -> Self {
        self.max_retained_segments = segments;
        self
    }

    /// Returns `self` with [`Self::purge_cadence`] set to `cadence`.
    #[must_use]
    #[inline]
    pub const fn with_purge_cadence(mut self, cadence: Duration) -> Self {
        self.purge_cadence = cadence;
        self
    }

    /// Returns `self` with [`Self::enable_hugepage_hint`] set to `enabled`.
    #[must_use]
    #[inline]
    pub const fn with_hugepage_hint(mut self, enabled: bool) -> Self {
        self.enable_hugepage_hint = enabled;
        self
    }

    /// Returns [`Self::purge_cadence`] as an `aequitas` [`Time<f64>`](crate::quantity::Time)
    /// quantity in SI seconds.
    ///
    /// [`Self::purge_cadence`] remains canonical as [`Duration`] because
    /// `aequitas` integer `Time` rejects sub-second scales.
    #[must_use]
    #[inline]
    pub fn purge_cadence_time(&self) -> crate::quantity::Time<f64> {
        crate::quantity::Time::from_base(self.purge_cadence.as_secs_f64())
    }

    /// Returns `self` with [`Self::purge_cadence`] set from an `aequitas`
    /// [`Time<f64>`](crate::quantity::Time) quantity in SI seconds.
    ///
    /// Returns `None` when the base second count is negative, `NaN`, infinite,
    /// or overflows [`Duration`].
    #[must_use]
    #[inline]
    pub fn try_with_purge_cadence_time(
        mut self,
        cadence: crate::quantity::Time<f64>,
    ) -> Option<Self> {
        let secs = cadence.into_base();
        let duration = Duration::try_from_secs_f64(secs).ok()?;
        self.purge_cadence = duration;
        Some(self)
    }
}

impl Default for MnemosyneOptions {
    #[inline]
    fn default() -> Self {
        Self {
            max_retained_segments: default_max_retained_segments(),
            purge_cadence: Duration::ZERO,
            enable_hugepage_hint: true,
        }
    }
}

/// Returns the current runtime configuration options snapshot.
#[inline]
pub fn get_options() -> MnemosyneOptions {
    use core::sync::atomic::Ordering;
    MnemosyneOptions {
        max_retained_segments: MAX_RETAINED_SEGMENTS.load(Ordering::Acquire),
        purge_cadence: load_purge_cadence(),
        enable_hugepage_hint: ENABLE_HUGEPAGE_HINT.load(Ordering::Acquire),
    }
}

/// Overwrites the runtime configuration options.
#[inline]
pub fn set_options(options: MnemosyneOptions) {
    use core::sync::atomic::Ordering;
    let clamped_retained = core::cmp::min(
        options.max_retained_segments,
        crate::constants::MAX_RETAINED_SEGMENTS_LIMIT,
    );
    MAX_RETAINED_SEGMENTS.store(clamped_retained, Ordering::Release);
    store_purge_cadence(options.purge_cadence);
    ENABLE_HUGEPAGE_HINT.store(options.enable_hugepage_hint, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::{
        MnemosyneOptions, cadence_millis, get_options, load_purge_cadence, set_options,
        store_purge_cadence,
    };
    use core::time::Duration;

    #[test]
    fn cadence_conversion_rounds_up_and_saturates() {
        assert_eq!(cadence_millis(Duration::ZERO), 0);
        assert_eq!(cadence_millis(Duration::from_nanos(1)), 1);
        assert_eq!(cadence_millis(Duration::from_micros(500)), 1);
        assert_eq!(cadence_millis(Duration::from_micros(1_900)), 2);
        assert_eq!(cadence_millis(Duration::MAX), usize::MAX);
    }

    #[test]
    fn cadence_round_trips_through_global_options() {
        // Keep all writes to the global cadence in one test in this binary.
        // Restore the full options snapshot even if an assertion panics.
        struct RestoreOptions(MnemosyneOptions);

        impl Drop for RestoreOptions {
            fn drop(&mut self) {
                set_options(self.0);
            }
        }

        let original = get_options();
        let _restore = RestoreOptions(original);
        for (cadence, expected) in [
            (Duration::from_millis(1), Duration::from_millis(1)),
            (Duration::from_millis(10), Duration::from_millis(10)),
            (Duration::from_millis(100), Duration::from_millis(100)),
            (Duration::from_secs(5), Duration::from_secs(5)),
            (Duration::from_mins(1), Duration::from_mins(1)),
            (Duration::from_micros(500), Duration::from_millis(1)),
            (Duration::from_micros(1_900), Duration::from_millis(2)),
            (Duration::ZERO, Duration::ZERO),
        ] {
            store_purge_cadence(cadence);
            assert_eq!(load_purge_cadence(), expected);
            set_options(MnemosyneOptions {
                purge_cadence: cadence,
                ..original
            });
            assert_eq!(get_options().purge_cadence, expected);
        }
    }

    #[test]
    fn purge_cadence_time_round_trips_and_rejects_invalid_values() {
        use crate::quantity::Time;

        for expected in [
            Duration::ZERO,
            Duration::from_millis(25),
            Duration::from_micros(500),
            Duration::from_secs(3),
        ] {
            let options = MnemosyneOptions::default().with_purge_cadence(expected);
            let time = options.purge_cadence_time();
            let rebuilt = MnemosyneOptions::default()
                .try_with_purge_cadence_time(time)
                .expect("valid non-negative finite duration");
            assert_eq!(rebuilt.purge_cadence, expected);
        }

        assert_eq!(
            MnemosyneOptions::default()
                .try_with_purge_cadence_time(Time::from_base(0.025))
                .expect("whole ms")
                .purge_cadence,
            Duration::from_millis(25)
        );
        assert_eq!(
            MnemosyneOptions::default()
                .try_with_purge_cadence_time(Time::from_base(0.000_5))
                .expect("sub-ms")
                .purge_cadence,
            Duration::from_micros(500)
        );

        for invalid in [
            Time::from_base(-0.001),
            Time::from_base(-1.0),
            Time::from_base(f64::NAN),
            Time::from_base(f64::INFINITY),
            Time::from_base(f64::NEG_INFINITY),
            Time::from_base(f64::MAX),
        ] {
            assert_eq!(
                MnemosyneOptions::default().try_with_purge_cadence_time(invalid),
                None
            );
        }
    }
}
