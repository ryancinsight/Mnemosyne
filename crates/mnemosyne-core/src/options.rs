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
/// See [`cadence_millis`] for the rounding. Every whole-millisecond value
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
    use super::{get_options, load_purge_cadence, set_options, store_purge_cadence};
    use crate::options::MnemosyneOptions;
    use core::time::Duration;

    #[test]
    fn purge_cadence_round_trips_the_millisecond_the_atomic_used_to_store() {
        for millis in [0_u64, 1, 10, 100, 5_000, 60_000] {
            let duration = Duration::from_millis(millis);
            store_purge_cadence(duration);
            assert_eq!(load_purge_cadence(), duration);
            set_options(MnemosyneOptions {
                purge_cadence: duration,
                ..MnemosyneOptions::default()
            });
            assert_eq!(get_options().purge_cadence, duration);
            assert_eq!(get_options().purge_cadence.as_millis(), u128::from(millis));
        }
        store_purge_cadence(Duration::ZERO);
    }

    #[test]
    fn sub_millisecond_cadence_rounds_up_and_stays_enabled() {
        store_purge_cadence(Duration::from_micros(500));
        assert_eq!(load_purge_cadence(), Duration::from_millis(1));
        set_options(MnemosyneOptions {
            purge_cadence: Duration::from_micros(500),
            ..MnemosyneOptions::default()
        });
        assert_eq!(get_options().purge_cadence, Duration::from_millis(1));

        store_purge_cadence(Duration::from_micros(1_900));
        assert_eq!(load_purge_cadence(), Duration::from_millis(2));

        store_purge_cadence(Duration::ZERO);
        assert_eq!(load_purge_cadence(), Duration::ZERO);
    }
}
