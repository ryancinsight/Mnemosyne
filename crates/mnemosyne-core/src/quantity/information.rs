//! Exact integer `aequitas::Information` (`Byte`) interoperability.
//!
//! Mnemosyne's byte-role newtypes keep raw `u32`/`u64`/`usize` payloads so they can
//! represent the full allocator domain (including `wasm32` lengths above
//! `512 MiB` where `bytes * 8` overflows `usize`), avoid bit-shifts on hot
//! paths, preserve `const fn`/`Hash`, and leave `Page`/`Segment` layouts
//! unchanged. This module adds checked, lossless conversions to and from
//! `aequitas` 0.14 exact integer `Information` (`Byte`) values.

pub use aequitas::quantity::IntegerUnitError;
pub use aequitas::systems::si::quantities::{Information, Time};
pub use aequitas::systems::si::units::Byte;

use super::{
    ActivationBytes, BlockBytes, DecommittedTailBytes, DomainCapacityBytes, FreedExtent,
    HardLimitBytes, HeadroomBytes, HugeMappingBytes, ReclaimedBytes, RequestedBytes,
    ReservationBytes, ReservedBytes, SampleInterval, SampleWeight, ScratchBytes, SoftLimitBytes,
    SramCapacityBytes, TileBytes, WeightBytes,
};

macro_rules! impl_info_try_from {
    ($ty:ty) => {
        impl TryFrom<$ty> for Information<usize> {
            type Error = IntegerUnitError;
            #[inline(always)]
            fn try_from(bytes: $ty) -> Result<Self, Self::Error> {
                bytes.try_to_information()
            }
        }
        impl TryFrom<Information<usize>> for $ty {
            type Error = IntegerUnitError;
            #[inline(always)]
            fn try_from(info: Information<usize>) -> Result<Self, Self::Error> {
                Self::try_from_information(info)
            }
        }
        impl TryFrom<Information<u64>> for $ty {
            type Error = IntegerUnitError;
            #[inline(always)]
            fn try_from(info: Information<u64>) -> Result<Self, Self::Error> {
                Self::try_from_information_u64(info)
            }
        }
    };
}

impl BlockBytes {
    /// Converts this `u32` block stride into exact `Information<u64>` bits.
    #[inline(always)]
    #[must_use]
    pub fn to_information_u64(self) -> Information<u64> {
        Information::from_base(u64::from(self.get()) * 8)
    }

    /// Converts this block stride into exact `Information<usize>` bits.
    ///
    /// # Errors
    /// Returns [`IntegerUnitError::Overflow`] if `bytes * 8` overflows `usize`.
    #[inline(always)]
    pub fn try_to_information(self) -> Result<Information<usize>, IntegerUnitError> {
        Information::<usize>::try_from_unit::<Byte>(self.as_usize())
    }

    /// Reconstructs a `BlockBytes` stride from an exact `Information<usize>`.
    ///
    /// # Errors
    /// Returns `NotDivisible` for fractional bytes or `Overflow` above `u32::MAX`.
    #[inline(always)]
    pub fn try_from_information(info: Information<usize>) -> Result<Self, IntegerUnitError> {
        u32::try_from(info.try_in_unit::<Byte>()?)
            .map(Self::new)
            .map_err(|_| IntegerUnitError::Overflow)
    }

    /// Reconstructs a `BlockBytes` stride from an exact `Information<u64>`.
    ///
    /// # Errors
    /// Returns `NotDivisible` for fractional bytes or `Overflow` above `u32::MAX`.
    #[inline(always)]
    pub fn try_from_information_u64(info: Information<u64>) -> Result<Self, IntegerUnitError> {
        u32::try_from(info.try_in_unit::<Byte>()?)
            .map(Self::new)
            .map_err(|_| IntegerUnitError::Overflow)
    }
}

impl From<BlockBytes> for Information<u64> {
    #[inline(always)]
    fn from(bytes: BlockBytes) -> Self {
        bytes.to_information_u64()
    }
}

impl_info_try_from!(BlockBytes);

// Narrow only at a requested representation boundary. Equal-width
// conversions are identities and optimize away.
#[inline]
fn byte_width<T, U: TryFrom<T>>(count: T) -> Result<U, IntegerUnitError> {
    U::try_from(count).map_err(|_| IntegerUnitError::Overflow)
}

macro_rules! impl_integer_information_interop {
    ($width:ty; $($ty:ty),+ $(,)?) => {
        $(
            impl $ty {
                /// Converts this byte count into exact `Information<usize>` bits.
                ///
                /// # Errors
                /// Returns [`IntegerUnitError::Overflow`] if `bytes * 8` overflows `usize`.
                #[inline(always)]
                pub fn try_to_information(self) -> Result<Information<usize>, IntegerUnitError> {
                    Information::<usize>::try_from_unit::<Byte>(byte_width(self.get())?)
                }

                /// Reconstructs this byte role from an exact `Information<usize>`.
                ///
                /// # Errors
                /// Returns [`IntegerUnitError::NotDivisible`] for fractional bytes.
                #[inline(always)]
                pub fn try_from_information(
                    info: Information<usize>,
                ) -> Result<Self, IntegerUnitError> {
                    byte_width::<_, $width>(info.try_in_unit::<Byte>()?).map(Self::new)
                }

                /// Converts this byte count into exact `Information<u64>` bits.
                ///
                /// # Errors
                /// Returns [`IntegerUnitError::Overflow`] if conversion or `* 8` overflows.
                #[inline(always)]
                pub fn try_to_information_u64(self) -> Result<Information<u64>, IntegerUnitError> {
                    let bytes = byte_width(self.get())?;
                    Information::<u64>::try_from_unit::<Byte>(bytes)
                }

                /// Reconstructs this byte role from an exact `Information<u64>`.
                ///
                /// # Errors
                /// Returns `NotDivisible` for fractional bytes or `Overflow` above the role’s width.
                #[inline(always)]
                pub fn try_from_information_u64(
                    info: Information<u64>,
                ) -> Result<Self, IntegerUnitError> {
                    byte_width::<_, $width>(info.try_in_unit::<Byte>()?).map(Self::new)
                }
            }
            impl_info_try_from!($ty);
            impl TryFrom<$ty> for Information<u64> {
                type Error = IntegerUnitError;
                #[inline(always)]
                fn try_from(bytes: $ty) -> Result<Self, Self::Error> {
                    bytes.try_to_information_u64()
                }
            }
        )+
    };
}

impl_integer_information_interop!(u64;
    DomainCapacityBytes,
    SoftLimitBytes,
    HardLimitBytes,
    ReservationBytes,
    ReservedBytes,
    HeadroomBytes,
);

impl_integer_information_interop!(usize;
    ActivationBytes,
    WeightBytes,
    ScratchBytes,
    TileBytes,
    DecommittedTailBytes,
    SramCapacityBytes,
    RequestedBytes,
    HugeMappingBytes,
    SampleInterval,
    SampleWeight,
    ReclaimedBytes,
);

impl FreedExtent {
    /// Converts the freed extent weight into exact `Information<usize>` bits.
    ///
    /// # Errors
    /// Returns [`IntegerUnitError::Overflow`] if `bytes * 8` overflows `usize`.
    #[inline(always)]
    pub fn try_to_information(self) -> Result<Information<usize>, IntegerUnitError> {
        self.weight().try_to_information()
    }

    /// Converts the freed extent weight into exact `Information<u64>` bits.
    ///
    /// # Errors
    /// Returns [`IntegerUnitError::Overflow`] if conversion or `* 8` overflows.
    #[inline(always)]
    pub fn try_to_information_u64(self) -> Result<Information<u64>, IntegerUnitError> {
        self.weight().try_to_information_u64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::{
        ALLOC_PAGE_BYTES, ALLOC_PAGE_INFORMATION, MAX_SMALL_ALLOC_INFORMATION,
        MAX_SMALL_ALLOC_SIZE, MIN_BLOCK_INFORMATION, MIN_BLOCK_SIZE, OS_PAGE_BYTES,
        OS_PAGE_INFORMATION, SEGMENT_INFORMATION, SEGMENT_SIZE,
    };
    use aequitas::unit::{
        Prefixed,
        prefixes::{Kibi, Mebi},
    };

    #[test]
    fn exact_round_trips_include_above_f64_precision_and_u32_max() {
        for bytes in [0_usize, 1, 16, 16_384, 1 << 20, usize::MAX / 8] {
            let info = RequestedBytes::new(bytes)
                .try_to_information()
                .expect("bytes fit in Information<usize>");
            assert_eq!(
                RequestedBytes::try_from(info),
                Ok(RequestedBytes::new(bytes))
            );
            assert_eq!(
                HugeMappingBytes::try_from(info),
                Ok(HugeMappingBytes::new(bytes))
            );
            assert_eq!(
                DecommittedTailBytes::try_from(info),
                Ok(DecommittedTailBytes::new(bytes))
            );
            assert_eq!(
                DecommittedTailBytes::new(bytes).try_to_information(),
                Ok(info)
            );
            assert_eq!(
                SampleInterval::try_from(info),
                Ok(SampleInterval::new(bytes))
            );
            assert_eq!(SampleWeight::try_from(info), Ok(SampleWeight::new(bytes)));
            assert_eq!(
                ReclaimedBytes::try_from(info),
                Ok(ReclaimedBytes::new(bytes))
            );
        }

        let beyond_f64 = (1_u64 << 53) + 1;
        let exact_u64 = Information::<u64>::try_from_unit::<Byte>(beyond_f64)
            .expect("2^53 + 1 bytes fit in Information<u64>");
        assert_eq!(exact_u64.try_in_unit::<Byte>(), Ok(beyond_f64));
        if let Ok(as_usize) = usize::try_from(beyond_f64) {
            let req = RequestedBytes::try_from(exact_u64).expect("fits in 64-bit usize");
            assert_eq!(req.get(), as_usize);
            assert_eq!(req.try_to_information_u64(), Ok(exact_u64));
        }

        let block_max = BlockBytes::new(u32::MAX);
        assert_eq!(
            BlockBytes::try_from(block_max.to_information_u64()),
            Ok(block_max)
        );
        assert_eq!(
            Information::<u64>::from(block_max).try_in_unit::<Byte>(),
            Ok(u64::from(u32::MAX))
        );
    }

    #[test]
    fn overflow_and_non_byte_aligned_bits_are_rejected() {
        let too_large = (usize::MAX / 8).saturating_add(1);
        assert_eq!(
            RequestedBytes::new(too_large).try_to_information(),
            Err(IntegerUnitError::Overflow)
        );
        assert_eq!(
            HugeMappingBytes::new(usize::MAX).try_to_information(),
            Err(IntegerUnitError::Overflow)
        );
        assert_eq!(
            FreedExtent::Mapping(HugeMappingBytes::new(usize::MAX)).try_to_information(),
            Err(IntegerUnitError::Overflow)
        );
        let over_u32 = Information::<u64>::try_from_unit::<Byte>(u64::from(u32::MAX) + 1)
            .expect("u32::MAX + 1 fits in Information<u64>");
        assert_eq!(
            BlockBytes::try_from(over_u32),
            Err(IntegerUnitError::Overflow)
        );
        let nine_bits = Information::<usize>::from_base(9);
        assert_eq!(
            RequestedBytes::try_from(nine_bits),
            Err(IntegerUnitError::NotDivisible)
        );
        assert_eq!(
            BlockBytes::try_from(nine_bits),
            Err(IntegerUnitError::NotDivisible)
        );
    }

    #[test]
    fn iec_prefixes_and_constant_companions_match_exact_bytes() {
        let half_mib =
            Information::<usize>::try_from_unit::<Prefixed<Kibi, Byte>>(512).expect("512 KiB fits");
        assert_eq!(
            SampleInterval::try_from(half_mib),
            Ok(SampleInterval::DEFAULT)
        );
        let one_mib =
            Information::<usize>::try_from_unit::<Prefixed<Mebi, Byte>>(1).expect("1 MiB fits");
        assert_eq!(
            ReclaimedBytes::try_from(one_mib),
            Ok(ReclaimedBytes::SPEED_UP_THRESHOLD)
        );
        assert_eq!(
            FreedExtent::Block(BlockBytes::new(64))
                .try_to_information()
                .and_then(Information::<usize>::try_in_unit::<Byte>),
            Ok(64)
        );
        assert_eq!(
            FreedExtent::Block(BlockBytes::new(64))
                .try_to_information_u64()
                .and_then(Information::<u64>::try_in_unit::<Byte>),
            Ok(64)
        );
        for (info, expected) in [
            (SEGMENT_INFORMATION, SEGMENT_SIZE),
            (ALLOC_PAGE_INFORMATION, ALLOC_PAGE_BYTES),
            (OS_PAGE_INFORMATION, OS_PAGE_BYTES),
            (MAX_SMALL_ALLOC_INFORMATION, MAX_SMALL_ALLOC_SIZE),
            (MIN_BLOCK_INFORMATION, MIN_BLOCK_SIZE),
        ] {
            assert_eq!(info.try_in_unit::<Byte>(), Ok(expected));
        }
    }
}
