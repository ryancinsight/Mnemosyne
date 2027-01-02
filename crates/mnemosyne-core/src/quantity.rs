//! Domain roles for byte counts.
//!
//! These newtypes stop a block stride, a requested size, a mapping length, a
//! profiler interval, and a reclaimed-byte threshold from being the same
//! `usize`. They are roles, not a unit system.
//!
//! Internal payloads stay exact `u32`/`u64`/`usize` byte integers so hot paths avoid
//! bit-shifts, `Page`/`Segment` layouts stay unchanged, and the full `usize`
//! domain remains representable (including `wasm32` lengths above `512 MiB`
//! where `bytes * 8` overflows `usize`). Checked, lossless conversions to and
//! from `aequitas` 0.14 exact integer [`Information`] (`Byte`) values live in
//! `information`.

mod information;

pub use information::{Byte, Information, IntegerUnitError, Time};

use core::fmt;

// These roles preserve the widths of the underlying counters and layouts.
// Explicit constructors keep a raw element count out of a byte position.
macro_rules! budget_bytes {
    ($role:ident, $scalar:ty, $doc:literal) => {
        #[doc = $doc]
        #[repr(transparent)]
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
        pub struct $role($scalar);

        impl $role {
            /// Zero bytes.
            pub const ZERO: Self = Self(0);

            /// Wrap an exact number of whole bytes.
            #[inline]
            #[must_use]
            pub const fn new(bytes: $scalar) -> Self {
                Self(bytes)
            }

            /// Return the byte count without converting to bits.
            #[inline]
            #[must_use]
            pub const fn get(self) -> $scalar {
                self.0
            }
        }
    };
}

budget_bytes!(
    DomainCapacityBytes,
    u64,
    "Reported physical memory capacity of a domain."
);
budget_bytes!(
    SoftLimitBytes,
    u64,
    "Soft pressure threshold for a memory domain."
);
budget_bytes!(
    HardLimitBytes,
    u64,
    "Hard admission ceiling for a memory domain."
);
budget_bytes!(
    ReservationBytes,
    u64,
    "Bytes acquired or released by one reservation."
);
budget_bytes!(
    ReservedBytes,
    u64,
    "Aggregate bytes currently held against a domain."
);
budget_bytes!(
    HeadroomBytes,
    u64,
    "Remaining bytes below a domain’s hard ceiling."
);
budget_bytes!(ActivationBytes, usize, "Activation storage per tile.");
budget_bytes!(WeightBytes, usize, "Weight storage per tile.");
budget_bytes!(ScratchBytes, usize, "Scratch storage per tile.");
budget_bytes!(TileBytes, usize, "Combined SRAM footprint of one tile.");
budget_bytes!(
    DecommittedTailBytes,
    usize,
    "Bytes decommitted from the tail of a huge mapping."
);

/// Reported SRAM capacity per compute unit. The absence of a reading
/// occupies the zero niche, preserving both the planner and allocator layouts.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SramCapacityBytes(Option<core::num::NonZeroUsize>);

impl SramCapacityBytes {
    /// The provider did not report a capacity.
    pub const UNKNOWN: Self = Self(None);

    /// Wrap a byte count. Zero means unreported.
    #[must_use]
    pub const fn new(bytes: usize) -> Self {
        Self(core::num::NonZeroUsize::new(bytes))
    }

    /// Provider reading, or `None` when unreported.
    #[must_use]
    pub const fn reported(self) -> Option<core::num::NonZeroUsize> {
        self.0
    }

    /// Exact byte count, using zero for an unreported capacity.
    #[must_use]
    pub const fn get(self) -> usize {
        match self.0 {
            Some(n) => n.get(),
            None => 0,
        }
    }
}

/// Bytes in one small-page block.
///
/// The width is `u32` because a small block is at most [`MAX_SMALL_ALLOC_SIZE`]
/// (16 KiB). A huge mapping length does not belong here: it does not fit.
///
/// [`MAX_SMALL_ALLOC_SIZE`]: crate::constants::MAX_SMALL_ALLOC_SIZE
#[repr(transparent)]
#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct BlockBytes(u32);

impl BlockBytes {
    /// No bytes.
    pub const ZERO: Self = Self(0);

    /// A block stride that already fits in `u32`.
    #[inline(always)]
    #[must_use]
    pub const fn new(bytes: u32) -> Self {
        Self(bytes)
    }

    /// A small-page stride.
    ///
    /// Returns `None` when `bytes` does not fit in `u32`. Every real size
    /// class does fit; the `None` path is the checked boundary that used to
    /// be a silent `as u32`.
    #[inline(always)]
    #[must_use]
    pub const fn from_small_stride(bytes: usize) -> Option<Self> {
        if bytes <= u32::MAX as usize {
            Some(Self(bytes as u32))
        } else {
            None
        }
    }

    /// The stored width.
    #[inline(always)]
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The stride as a `usize` address offset.
    ///
    /// Widening `u32` to `usize` is exact on every supported target.
    #[inline(always)]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// `true` when the stride is zero (an uninitialised or non-small page).
    #[inline(always)]
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Debug for BlockBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} B block", self.0)
    }
}

impl fmt::Display for BlockBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} B", self.0)
    }
}

/// Bytes the caller asked to allocate.
///
/// Distinct from [`BlockBytes`]: the request is not the size-class stride the
/// page records, and passing one where the other is required does not compile.
#[repr(transparent)]
#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct RequestedBytes(usize);

impl RequestedBytes {
    /// No bytes requested.
    pub const ZERO: Self = Self(0);

    /// A requested payload length.
    #[inline(always)]
    #[must_use]
    pub const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    /// The requested length.
    #[inline(always)]
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

impl fmt::Debug for RequestedBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} B requested", self.0)
    }
}

/// Length of one OS mapping that backs a large or huge allocation.
///
/// This is `usize`, not [`BlockBytes`]. The mapping length used to be stored
/// in the page's `u32` block field, which truncates at 4 GiB.
#[repr(transparent)]
#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HugeMappingBytes(usize);

impl HugeMappingBytes {
    /// No mapping.
    pub const ZERO: Self = Self(0);

    /// A mapping length in bytes.
    #[inline(always)]
    #[must_use]
    pub const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    /// The mapping length.
    #[inline(always)]
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }

    /// `true` when no huge mapping length is recorded.
    #[inline(always)]
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Debug for HugeMappingBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} B mapping", self.0)
    }
}

/// Mean byte distance between profiler samples.
#[repr(transparent)]
#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SampleInterval(usize);

impl SampleInterval {
    /// The historical default, 512 KiB between samples.
    pub const DEFAULT: Self = Self(512 * 1024);

    /// A mean byte distance.
    #[inline(always)]
    #[must_use]
    pub const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    /// The mean distance in bytes.
    #[inline(always)]
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

impl fmt::Debug for SampleInterval {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} B sample interval", self.0)
    }
}

/// Byte weight of one profiler sample.
///
/// A sample count is not a weight. Folding a profile adds weights.
#[repr(transparent)]
#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SampleWeight(usize);

impl SampleWeight {
    /// A zero weight.
    pub const ZERO: Self = Self(0);

    /// A weight of `bytes`.
    #[inline(always)]
    #[must_use]
    pub const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    /// The weight in bytes.
    #[inline(always)]
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }

    /// The weight of a requested allocation, recorded as its byte length.
    #[inline(always)]
    #[must_use]
    pub const fn from_requested(bytes: RequestedBytes) -> Self {
        Self(bytes.get())
    }

    /// The weight of a freed small block, recorded as its stride.
    #[inline(always)]
    #[must_use]
    pub const fn from_block(bytes: BlockBytes) -> Self {
        Self(bytes.as_usize())
    }

    /// The weight of a freed direct mapping, recorded as its usable suffix.
    #[inline(always)]
    #[must_use]
    pub const fn from_mapping(bytes: HugeMappingBytes) -> Self {
        Self(bytes.get())
    }
}

impl core::ops::Add for SampleWeight {
    type Output = Self;

    #[inline(always)]
    fn add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl core::ops::AddAssign for SampleWeight {
    #[inline(always)]
    fn add_assign(&mut self, rhs: Self) {
        self.0 = self.0.saturating_add(rhs.0);
    }
}

impl fmt::Debug for SampleWeight {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} B weight", self.0)
    }
}

impl fmt::Display for SampleWeight {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// Bytes a decay step released back to the operating system.
///
/// Not a millisecond count. The adaptive interval takes this and a
/// [`crate::route()`] is not involved; the two parameters of the old
/// `next_interval(current_ms, base_ms, freed)` split so the byte argument
/// cannot be passed as a duration.
#[repr(transparent)]
#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ReclaimedBytes(usize);

impl ReclaimedBytes {
    /// Nothing reclaimed.
    pub const ZERO: Self = Self(0);

    /// One mebibyte, the historical speed-up threshold.
    pub const SPEED_UP_THRESHOLD: Self = Self(1 << 20);

    /// A reclaimed length.
    #[inline(always)]
    #[must_use]
    pub const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    /// The reclaimed length.
    #[inline(always)]
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

impl fmt::Debug for ReclaimedBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} B reclaimed", self.0)
    }
}

/// What a free reports to the profiler.
///
/// The allocation hook takes [`RequestedBytes`]. A free reports either the
/// small-page stride or the direct-mapping suffix, so a requested length
/// cannot be passed where a freed extent is required.
///
/// Closed by design, not `#[non_exhaustive]`: a free releases either a block
/// or a whole mapping, and no third kind exists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FreedExtent {
    /// A small-page block stride.
    Block(BlockBytes),
    /// Usable suffix of a large or huge mapping.
    Mapping(HugeMappingBytes),
}

impl FreedExtent {
    /// The byte length the profiler records for this free.
    #[inline(always)]
    #[must_use]
    pub const fn weight(self) -> SampleWeight {
        match self {
            Self::Block(bytes) => SampleWeight::from_block(bytes),
            Self::Mapping(bytes) => SampleWeight::from_mapping(bytes),
        }
    }

    /// The length as a `usize`, for the untyped C trace hook.
    #[inline(always)]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.weight().get()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BlockBytes, FreedExtent, HugeMappingBytes, ReclaimedBytes, RequestedBytes, SampleInterval,
        SampleWeight,
    };

    #[test]
    fn block_bytes_round_trip_every_u32_stride_the_old_cast_kept() {
        for value in [0_u32, 1, 16, 16_384, u32::MAX] {
            let typed = BlockBytes::new(value);
            assert_eq!(typed.get(), value);
            assert_eq!(typed.as_usize(), value as usize);
            assert_eq!(BlockBytes::from_small_stride(value as usize), Some(typed));
        }
    }

    #[test]
    fn small_stride_rejects_a_length_that_does_not_fit() {
        assert_eq!(
            BlockBytes::from_small_stride((u32::MAX as usize).saturating_add(1)),
            None
        );
    }

    #[test]
    fn mapping_bytes_match_the_u32_cast_when_the_length_fits() {
        for bytes in [0_usize, 1, 0x4000, u32::MAX as usize] {
            let typed = HugeMappingBytes::new(bytes);
            assert_eq!(typed.get(), bytes);
            assert_eq!(typed.get(), bytes as u32 as usize);
        }
    }

    #[test]
    fn mapping_bytes_keep_a_length_the_u32_cast_truncates() {
        let bytes = (u32::MAX as usize).saturating_add(1);
        assert_eq!(HugeMappingBytes::new(bytes).get(), bytes);
        assert_ne!(bytes as u32 as usize, bytes);
    }

    #[test]
    fn sample_weight_fold_matches_adding_the_underlying_lengths() {
        let weights = [
            SampleWeight::from_requested(RequestedBytes::new(64)),
            SampleWeight::from_block(BlockBytes::new(80)),
            SampleWeight::from_mapping(HugeMappingBytes::new(4096)),
        ];
        let folded = weights
            .into_iter()
            .fold(SampleWeight::ZERO, |sum, weight| sum + weight);
        assert_eq!(folded.get(), 64 + 80 + 4096);
    }

    #[test]
    fn freed_extent_weight_matches_the_length_it_wraps() {
        let block = FreedExtent::Block(BlockBytes::new(32));
        let mapping = FreedExtent::Mapping(HugeMappingBytes::new(1 << 20));
        assert_eq!(block.as_usize(), 32);
        assert_eq!(mapping.as_usize(), 1 << 20);
        assert_eq!(block.weight(), SampleWeight::new(32));
    }

    #[test]
    fn reclaimed_threshold_and_sample_interval_keep_their_historical_magnitudes() {
        assert_eq!(ReclaimedBytes::SPEED_UP_THRESHOLD.get(), 1 << 20);
        assert_eq!(SampleInterval::DEFAULT.get(), 512 * 1024);
    }
}
