//! Global thread-safe runtime configuration options.
//!
//! These options are populated once at startup from environment variables
//! and accessed via relaxed atomic reads throughout the allocator.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use core::time::Duration;

use crate::constants::{ALLOC_PAGE_BYTES, SEGMENT_SIZE};
use crate::quantity::{Byte, Information, IntegerUnitError};

/// Tri-state Transparent Huge Pages (`THP`) policy, modeled after mimalloc's
/// `allow_thp` (`0` = never, `1` = always, `2` = auto).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ThpMode {
    /// Disable `MADV_HUGEPAGE` hints and allow sub-2 MiB `MADV_DONTNEED` resets.
    Never = 0,
    /// Always emit `MADV_HUGEPAGE` hints when supported and avoid sub-THP splits.
    Always = 1,
    /// Default heuristic: advise THP on segment-sized mappings and use a
    /// THP-aware default minimal purge size (2 MiB on Linux).
    #[default]
    Auto = 2,
}

impl ThpMode {
    /// Decodes a raw `u8` mode (`0`, `1`, or `2`).
    #[must_use]
    #[inline]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Never),
            1 => Some(Self::Always),
            2 => Some(Self::Auto),
            _ => None,
        }
    }

    /// Encodes this mode as its canonical `u8` discriminant (`0`, `1`, or `2`).
    #[must_use]
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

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

static ALLOW_THP: AtomicU8 = AtomicU8::new(ThpMode::Auto.as_u8());
static MINIMAL_PURGE_SIZE: AtomicUsize = AtomicUsize::new(0);
static ALLOW_LARGE_OS_PAGES: AtomicBool = AtomicBool::new(false);
static RESERVE_HUGE_OS_PAGES: AtomicUsize = AtomicUsize::new(0);
static DECAY_WARM_SEGMENTS: AtomicUsize = AtomicUsize::new(0);
static USE_RESERVATION_ARENA: AtomicBool = AtomicBool::new(default_use_reservation_arena());
static BIN_STATS_ENABLED: AtomicBool = AtomicBool::new(true);

const fn default_use_reservation_arena() -> bool {
    !cfg!(any(miri, target_pointer_width = "32"))
}

/// Loads whether multi-segment reservation arenas are enabled for fresh segment allocation.
#[must_use]
#[inline]
pub fn load_use_reservation_arena() -> bool {
    USE_RESERVATION_ARENA.load(Ordering::Acquire)
}

/// Stores whether multi-segment reservation arenas are enabled for fresh segment allocation.
#[inline]
pub fn store_use_reservation_arena(enabled: bool) {
    USE_RESERVATION_ARENA.store(enabled, Ordering::Release);
}

/// Loads whether per-size-class `bin_stats` recording is enabled on hot alloc/free paths.
#[must_use]
#[inline]
pub fn load_bin_stats_enabled() -> bool {
    BIN_STATS_ENABLED.load(Ordering::Relaxed)
}

/// Stores whether per-size-class `bin_stats` recording is enabled on hot alloc/free paths.
#[inline]
pub fn store_bin_stats_enabled(enabled: bool) {
    BIN_STATS_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Loads the configured [`ThpMode`].
#[must_use]
#[inline]
pub fn load_allow_thp() -> ThpMode {
    ThpMode::from_u8(ALLOW_THP.load(Ordering::Acquire)).unwrap_or(ThpMode::Auto)
}

/// Stores the [`ThpMode`] policy and keeps [`ENABLE_HUGEPAGE_HINT`] consistent.
#[inline]
pub fn store_allow_thp(mode: ThpMode) {
    ALLOW_THP.store(mode.as_u8(), Ordering::Release);
    ENABLE_HUGEPAGE_HINT.store(!matches!(mode, ThpMode::Never), Ordering::Release);
}

/// Loads the configured minimal purge size in bytes (`0` means automatic).
#[must_use]
#[inline]
pub fn load_minimal_purge_size() -> usize {
    MINIMAL_PURGE_SIZE.load(Ordering::Acquire)
}

/// Stores the minimal purge size in bytes (`0` restores automatic selection).
#[inline]
pub fn store_minimal_purge_size(bytes: usize) {
    MINIMAL_PURGE_SIZE.store(bytes, Ordering::Release);
}

/// Returns the effective minimal purge size in bytes.
///
/// Uses the explicitly configured non-zero value if present. Otherwise, on
/// Linux with THP active (`load_allow_thp() != ThpMode::Never` and
/// `ENABLE_HUGEPAGE_HINT == true`), defaults to `SEGMENT_SIZE` (2 MiB) to
/// avoid splitting Transparent Huge Pages; elsewhere defaults to
/// `ALLOC_PAGE_BYTES` (64 KiB).
#[must_use]
#[inline]
pub fn effective_minimal_purge_size() -> usize {
    let configured = MINIMAL_PURGE_SIZE.load(Ordering::Acquire);
    if configured != 0 {
        return configured;
    }
    if cfg!(target_os = "linux")
        && load_allow_thp() != ThpMode::Never
        && ENABLE_HUGEPAGE_HINT.load(Ordering::Relaxed)
    {
        SEGMENT_SIZE
    } else {
        ALLOC_PAGE_BYTES
    }
}

/// Loads whether explicit large/huge OS pages (`MAP_HUGETLB` / `MEM_LARGE_PAGES`)
/// may be attempted for fresh segments.
#[must_use]
#[inline]
pub fn load_allow_large_os_pages() -> bool {
    ALLOW_LARGE_OS_PAGES.load(Ordering::Acquire)
}

/// Stores whether explicit large/huge OS pages may be attempted for fresh segments.
#[inline]
pub fn store_allow_large_os_pages(enabled: bool) {
    ALLOW_LARGE_OS_PAGES.store(enabled, Ordering::Release);
}

/// Loads the configured count of 1 GiB huge OS pages to pre-reserve.
///
/// Reserved configuration currently exposed for callers constructing
/// `HugeOsPageArena` explicitly; automatic arena pre-reservation is not yet
/// wired into startup.
#[must_use]
#[inline]
pub fn load_reserve_huge_os_pages() -> usize {
    RESERVE_HUGE_OS_PAGES.load(Ordering::Acquire)
}

/// Stores the configured count of 1 GiB huge OS pages to pre-reserve.
///
/// Reserved configuration currently exposed for callers constructing
/// `HugeOsPageArena` explicitly; automatic arena pre-reservation is not yet
/// wired into startup.
#[inline]
pub fn store_reserve_huge_os_pages(pages_1gib: usize) {
    RESERVE_HUGE_OS_PAGES.store(pages_1gib, Ordering::Release);
}

/// Loads the warm committed segment count preserved by the background decay
/// worker (`0` preserves full-purge behavior).
#[must_use]
#[inline]
pub fn load_decay_warm_segments() -> usize {
    DECAY_WARM_SEGMENTS.load(Ordering::Acquire)
}

/// Stores the warm committed segment count preserved by the background decay
/// worker (`0` disables warm retention during background sweeps).
#[inline]
pub fn store_decay_warm_segments(segments: usize) {
    DECAY_WARM_SEGMENTS.store(segments, Ordering::Release);
}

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
    Duration::from_millis(PURGE_CADENCE_MILLIS.load(Ordering::Acquire) as u64)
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
    PURGE_CADENCE_MILLIS.store(cadence_millis(cadence), Ordering::Release);
}

/// Runtime configuration options for the Mnemosyne allocator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent runtime toggle fields on public non_exhaustive options struct"
)]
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
    /// Tri-state Transparent Huge Pages policy (`Never = 0`, `Always = 1`, `Auto = 2`).
    pub allow_thp: ThpMode,
    /// Minimum contiguous byte length for zeroing/eager page resets (`0` = automatic).
    pub minimal_purge_size: usize,
    /// Whether to attempt explicit large/huge OS pages (`MAP_HUGETLB` / `MEM_LARGE_PAGES`)
    /// when mapping fresh segments, falling back gracefully when unavailable.
    pub allow_large_os_pages: bool,
    /// Number of 1 GiB huge OS pages requested for pre-reserved huge-page arenas.
    pub reserve_huge_os_pages: usize,
    /// Number of warm reset segments preserved by background decay sweeps
    /// (`0` preserves full-purge default behavior).
    pub decay_warm_segments: usize,
    /// Whether multi-segment reservation arenas are used for fresh segments.
    pub use_reservation_arena: bool,
    /// Whether per-size-class `bin_stats` recording runs on hot alloc/free paths.
    pub enable_bin_stats: bool,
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
    ///
    /// Setting `false` also sets [`Self::allow_thp`] to [`ThpMode::Never`];
    /// setting `true` promotes [`ThpMode::Never`] back to [`ThpMode::Auto`].
    #[must_use]
    #[inline]
    pub const fn with_hugepage_hint(mut self, enabled: bool) -> Self {
        self.enable_hugepage_hint = enabled;
        if !enabled {
            self.allow_thp = ThpMode::Never;
        } else if matches!(self.allow_thp, ThpMode::Never) {
            self.allow_thp = ThpMode::Auto;
        }
        self
    }

    /// Returns `self` with [`Self::allow_thp`] set to `mode` and
    /// [`Self::enable_hugepage_hint`] synchronized accordingly.
    #[must_use]
    #[inline]
    pub const fn with_allow_thp(mut self, mode: ThpMode) -> Self {
        self.allow_thp = mode;
        self.enable_hugepage_hint = !matches!(mode, ThpMode::Never);
        self
    }

    /// Returns `self` with [`Self::minimal_purge_size`] set to `bytes`.
    #[must_use]
    #[inline]
    pub const fn with_minimal_purge_size(mut self, bytes: usize) -> Self {
        self.minimal_purge_size = bytes;
        self
    }

    /// Returns [`Self::minimal_purge_size`] as an exact [`Information<usize>`].
    ///
    /// # Errors
    ///
    /// Returns [`IntegerUnitError::Overflow`] if `minimal_purge_size * 8` overflows `usize`.
    #[inline]
    pub fn minimal_purge_size_info(&self) -> Result<Information<usize>, IntegerUnitError> {
        Information::<usize>::try_from_unit::<Byte>(self.minimal_purge_size)
    }

    /// Returns `self` with [`Self::minimal_purge_size`] set from an exact
    /// [`Information<usize>`] byte count, or `None` if conversion to whole
    /// bytes is not exact.
    #[must_use]
    #[inline]
    pub fn try_with_minimal_purge_size_info(mut self, info: Information<usize>) -> Option<Self> {
        let bytes = info.try_in_unit::<Byte>().ok()?;
        self.minimal_purge_size = bytes;
        Some(self)
    }

    /// Returns `self` with [`Self::allow_large_os_pages`] set to `enabled`.
    #[must_use]
    #[inline]
    pub const fn with_allow_large_os_pages(mut self, enabled: bool) -> Self {
        self.allow_large_os_pages = enabled;
        self
    }

    /// Returns `self` with [`Self::reserve_huge_os_pages`] set to `pages_1gib`.
    #[must_use]
    #[inline]
    pub const fn with_reserve_huge_os_pages(mut self, pages_1gib: usize) -> Self {
        self.reserve_huge_os_pages = pages_1gib;
        self
    }

    /// Returns `self` with [`Self::decay_warm_segments`] set to `segments`.
    #[must_use]
    #[inline]
    pub const fn with_decay_warm_segments(mut self, segments: usize) -> Self {
        self.decay_warm_segments = segments;
        self
    }

    /// Returns `self` with [`Self::use_reservation_arena`] set to `enabled`.
    #[must_use]
    #[inline]
    pub const fn with_reservation_arena(mut self, enabled: bool) -> Self {
        self.use_reservation_arena = enabled;
        self
    }

    /// Returns `self` with [`Self::enable_bin_stats`] set to `enabled`.
    #[must_use]
    #[inline]
    pub const fn with_bin_stats(mut self, enabled: bool) -> Self {
        self.enable_bin_stats = enabled;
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
            allow_thp: ThpMode::Auto,
            minimal_purge_size: 0,
            allow_large_os_pages: false,
            reserve_huge_os_pages: 0,
            decay_warm_segments: 0,
            use_reservation_arena: default_use_reservation_arena(),
            enable_bin_stats: true,
        }
    }
}

/// Returns the current runtime configuration options snapshot.
#[inline]
pub fn get_options() -> MnemosyneOptions {
    MnemosyneOptions {
        max_retained_segments: MAX_RETAINED_SEGMENTS.load(Ordering::Acquire),
        purge_cadence: load_purge_cadence(),
        enable_hugepage_hint: ENABLE_HUGEPAGE_HINT.load(Ordering::Acquire),
        allow_thp: load_allow_thp(),
        minimal_purge_size: load_minimal_purge_size(),
        allow_large_os_pages: load_allow_large_os_pages(),
        reserve_huge_os_pages: load_reserve_huge_os_pages(),
        decay_warm_segments: load_decay_warm_segments(),
        use_reservation_arena: load_use_reservation_arena(),
        enable_bin_stats: load_bin_stats_enabled(),
    }
}

/// Overwrites the runtime configuration options.
#[inline]
pub fn set_options(options: MnemosyneOptions) {
    let clamped_retained = core::cmp::min(
        options.max_retained_segments,
        crate::constants::MAX_RETAINED_SEGMENTS_LIMIT,
    );
    let effective_thp = if options.enable_hugepage_hint {
        options.allow_thp
    } else {
        ThpMode::Never
    };
    MAX_RETAINED_SEGMENTS.store(clamped_retained, Ordering::Release);
    store_purge_cadence(options.purge_cadence);
    ALLOW_THP.store(effective_thp.as_u8(), Ordering::Release);
    ENABLE_HUGEPAGE_HINT.store(!matches!(effective_thp, ThpMode::Never), Ordering::Release);
    store_minimal_purge_size(options.minimal_purge_size);
    store_allow_large_os_pages(options.allow_large_os_pages);
    store_reserve_huge_os_pages(options.reserve_huge_os_pages);
    store_decay_warm_segments(options.decay_warm_segments);
    store_use_reservation_arena(options.use_reservation_arena);
    store_bin_stats_enabled(options.enable_bin_stats);
}

#[cfg(test)]
mod tests {
    use super::{
        ALLOC_PAGE_BYTES, MnemosyneOptions, SEGMENT_SIZE, ThpMode, cadence_millis,
        effective_minimal_purge_size, get_options, load_allow_large_os_pages, load_allow_thp,
        load_decay_warm_segments, load_minimal_purge_size, load_purge_cadence,
        load_reserve_huge_os_pages, set_options, store_purge_cadence,
    };
    use crate::quantity::{Byte, Information};
    use core::time::Duration;

    struct RestoreOptions(MnemosyneOptions);

    impl Drop for RestoreOptions {
        fn drop(&mut self) {
            set_options(self.0);
        }
    }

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

    #[test]
    fn thp_mode_and_extended_options_sync_and_round_trip() {
        assert_eq!(ThpMode::from_u8(0), Some(ThpMode::Never));
        assert_eq!(ThpMode::from_u8(1), Some(ThpMode::Always));
        assert_eq!(ThpMode::from_u8(2), Some(ThpMode::Auto));
        assert_eq!(ThpMode::from_u8(3), None);

        let opts = MnemosyneOptions::default()
            .with_allow_thp(ThpMode::Never)
            .with_minimal_purge_size(ALLOC_PAGE_BYTES)
            .with_allow_large_os_pages(true)
            .with_reserve_huge_os_pages(2)
            .with_decay_warm_segments(4);
        assert!(!opts.enable_hugepage_hint);
        assert_eq!(opts.allow_thp, ThpMode::Never);
        let re_enabled = opts.with_hugepage_hint(true);
        assert_eq!(re_enabled.allow_thp, ThpMode::Auto);
        assert!(re_enabled.enable_hugepage_hint);

        let info = opts.minimal_purge_size_info().expect("fits in Information");
        assert_eq!(
            info.try_in_unit::<Byte>().expect("exact bytes"),
            ALLOC_PAGE_BYTES
        );
        let rebuilt = MnemosyneOptions::default()
            .try_with_minimal_purge_size_info(info)
            .expect("exact round-trip");
        assert_eq!(rebuilt.minimal_purge_size, ALLOC_PAGE_BYTES);
        assert!(
            MnemosyneOptions::default()
                .try_with_minimal_purge_size_info(Information::from_base(1))
                .is_none()
        );

        let original = get_options();
        let _restore = RestoreOptions(original);
        set_options(opts);
        assert_eq!(load_allow_thp(), ThpMode::Never);
        assert_eq!(load_minimal_purge_size(), ALLOC_PAGE_BYTES);
        assert_eq!(effective_minimal_purge_size(), ALLOC_PAGE_BYTES);
        assert!(load_allow_large_os_pages());
        assert_eq!(load_reserve_huge_os_pages(), 2);
        assert_eq!(load_decay_warm_segments(), 4);

        // Disable hint via legacy flag must force ThpMode::Never.
        set_options(MnemosyneOptions {
            allow_thp: ThpMode::Always,
            enable_hugepage_hint: false,
            minimal_purge_size: 0,
            ..opts
        });
        assert_eq!(load_allow_thp(), ThpMode::Never);
        assert_eq!(effective_minimal_purge_size(), ALLOC_PAGE_BYTES);

        // Auto mode on Linux defaults to SEGMENT_SIZE.
        set_options(MnemosyneOptions::default());
        assert_eq!(load_allow_thp(), ThpMode::Auto);
        assert_eq!(
            effective_minimal_purge_size(),
            if cfg!(target_os = "linux") {
                SEGMENT_SIZE
            } else {
                ALLOC_PAGE_BYTES
            }
        );
    }
}
