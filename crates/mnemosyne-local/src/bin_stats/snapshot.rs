/// Per-size-class allocation statistics snapshot.
///
/// Non-exhaustive: this is telemetry the allocator *produces*, and its field
/// set grows as new counters are added — `requested_bytes` was the most recent.
/// Marking it so keeps each addition a non-breaking change instead of a major
/// one. Construct via [`Default`] and read the fields.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct BinSnapshot {
    /// Total allocations served from this size class.
    pub alloc_count: u64,
    /// Total frees returned to this size class.
    pub dealloc_count: u64,
    /// Cumulative bytes allocated (size-class block size × alloc_count).
    ///
    /// The product saturates at `u64::MAX` rather than wrapping.
    pub alloc_bytes: u64,
    /// Cumulative user-requested bytes for this class.
    ///
    /// Populated by `record_alloc_with_size`; zero when the call sites only
    /// use `record_alloc`. Internal fragmentation =
    /// `(alloc_bytes - requested_bytes) / alloc_bytes`.
    pub requested_bytes: u64,
    /// Block size of this size class in bytes.
    pub block_size: usize,
    /// Live allocation estimate: `alloc_count − dealloc_count`.
    ///
    /// Under-estimates because the two counters are not snapshotted
    /// atomically, but never negative from the caller's perspective:
    /// subtraction uses saturating arithmetic.
    pub live_estimate: u64,
}

impl BinSnapshot {
    /// Counters advanced since `baseline`, saturating at zero where one
    /// decreased or was reset.
    ///
    /// Lives here rather than at the call site because [`BinSnapshot`] is
    /// `#[non_exhaustive]`: only this crate may build one by literal, so a new
    /// counter field extends this method instead of breaking every consumer
    /// that computes a delta.
    #[must_use]
    pub fn saturating_delta(&self, baseline: &Self) -> Self {
        Self {
            alloc_count: self.alloc_count.saturating_sub(baseline.alloc_count),
            dealloc_count: self.dealloc_count.saturating_sub(baseline.dealloc_count),
            alloc_bytes: self.alloc_bytes.saturating_sub(baseline.alloc_bytes),
            requested_bytes: self
                .requested_bytes
                .saturating_sub(baseline.requested_bytes),
            block_size: self.block_size,
            live_estimate: self.live_estimate.saturating_sub(baseline.live_estimate),
        }
    }

    /// Fragmentation ratio: `live_bytes / alloc_bytes`, in `[0.0, 1.0]`.
    ///
    /// Returns `0.0` when nothing has ever been allocated in this class.
    #[inline]
    #[must_use]
    pub fn fragmentation_ratio(&self) -> f64 {
        if self.alloc_bytes == 0 {
            return 0.0;
        }
        let live_bytes = self.live_estimate.saturating_mul(self.block_size as u64);
        (live_bytes as f64 / self.alloc_bytes as f64).min(1.0)
    }

    /// Internal fragmentation: `(alloc_bytes - requested_bytes) / alloc_bytes`.
    ///
    /// Returns `0.0` when `requested_bytes` is zero (not tracked) or
    /// `alloc_bytes` is zero.
    #[inline]
    #[must_use]
    pub fn internal_fragmentation_ratio(&self) -> f64 {
        if self.alloc_bytes == 0 || self.requested_bytes == 0 {
            return 0.0;
        }
        let waste = self.alloc_bytes.saturating_sub(self.requested_bytes);
        (waste as f64 / self.alloc_bytes as f64).min(1.0)
    }

    /// Live bytes in this class: `live_estimate × block_size`.
    #[inline]
    #[must_use]
    pub fn live_bytes(&self) -> u64 {
        self.live_estimate.saturating_mul(self.block_size as u64)
    }

    /// Cumulative bytes allocated as an exact `aequitas`
    /// [`Information`](mnemosyne_core::quantity::Information) count.
    ///
    /// # Errors
    ///
    /// Returns [`IntegerUnitError::Overflow`](mnemosyne_core::quantity::IntegerUnitError::Overflow)
    /// when `alloc_bytes * 8` overflows `u64`.
    #[inline]
    pub fn alloc_bytes_info(
        &self,
    ) -> Result<
        mnemosyne_core::quantity::Information<u64>,
        mnemosyne_core::quantity::IntegerUnitError,
    > {
        mnemosyne_core::quantity::Information::<u64>::try_from_unit::<mnemosyne_core::quantity::Byte>(
            self.alloc_bytes,
        )
    }

    /// Cumulative user-requested bytes as an exact `aequitas`
    /// [`Information`](mnemosyne_core::quantity::Information) count.
    ///
    /// # Errors
    ///
    /// Returns [`IntegerUnitError::Overflow`](mnemosyne_core::quantity::IntegerUnitError::Overflow)
    /// when `requested_bytes * 8` overflows `u64`.
    #[inline]
    pub fn requested_bytes_info(
        &self,
    ) -> Result<
        mnemosyne_core::quantity::Information<u64>,
        mnemosyne_core::quantity::IntegerUnitError,
    > {
        mnemosyne_core::quantity::Information::<u64>::try_from_unit::<mnemosyne_core::quantity::Byte>(
            self.requested_bytes,
        )
    }

    /// Live bytes estimate (`live_bytes()`) as an exact `aequitas`
    /// [`Information`](mnemosyne_core::quantity::Information) count.
    ///
    /// # Errors
    ///
    /// Returns [`IntegerUnitError::Overflow`](mnemosyne_core::quantity::IntegerUnitError::Overflow)
    /// when `live_bytes() * 8` overflows `u64`.
    #[inline]
    pub fn live_bytes_info(
        &self,
    ) -> Result<
        mnemosyne_core::quantity::Information<u64>,
        mnemosyne_core::quantity::IntegerUnitError,
    > {
        mnemosyne_core::quantity::Information::<u64>::try_from_unit::<mnemosyne_core::quantity::Byte>(
            self.live_bytes(),
        )
    }

    /// Block stride of this size class as a typed [`BlockBytes`], or `None`
    /// when `block_size` does not fit in `u32`.
    ///
    /// [`BlockBytes`]: mnemosyne_core::quantity::BlockBytes
    #[inline]
    #[must_use]
    pub const fn block_bytes(&self) -> Option<mnemosyne_core::quantity::BlockBytes> {
        mnemosyne_core::quantity::BlockBytes::from_small_stride(self.block_size)
    }
}

#[cfg(test)]
mod tests {
    use super::BinSnapshot;
    use mnemosyne_core::quantity::{BlockBytes, Byte, Information, IntegerUnitError};

    #[test]
    fn typed_accessors_round_trip_exact_bytes() {
        let snap = BinSnapshot {
            alloc_count: 10,
            dealloc_count: 4,
            alloc_bytes: 640,
            requested_bytes: 500,
            block_size: 64,
            live_estimate: 6,
        };
        assert_eq!(
            snap.alloc_bytes_info()
                .and_then(Information::<u64>::try_in_unit::<Byte>),
            Ok(640)
        );
        assert_eq!(
            snap.requested_bytes_info()
                .and_then(Information::<u64>::try_in_unit::<Byte>),
            Ok(500)
        );
        assert_eq!(
            snap.live_bytes_info()
                .and_then(Information::<u64>::try_in_unit::<Byte>),
            Ok(384)
        );
        assert_eq!(snap.block_bytes(), Some(BlockBytes::new(64)));
    }

    #[test]
    fn typed_accessors_reject_overflow_and_max_boundaries() {
        let max_exact = u64::MAX / 8;
        let boundary = BinSnapshot {
            alloc_bytes: max_exact,
            requested_bytes: max_exact,
            live_estimate: max_exact,
            block_size: 1,
            ..BinSnapshot::default()
        };
        assert_eq!(
            boundary
                .alloc_bytes_info()
                .and_then(Information::<u64>::try_in_unit::<Byte>),
            Ok(max_exact)
        );
        assert_eq!(
            boundary
                .requested_bytes_info()
                .and_then(Information::<u64>::try_in_unit::<Byte>),
            Ok(max_exact)
        );
        assert_eq!(
            boundary
                .live_bytes_info()
                .and_then(Information::<u64>::try_in_unit::<Byte>),
            Ok(max_exact)
        );

        let overflowing = BinSnapshot {
            alloc_bytes: max_exact + 1,
            requested_bytes: u64::MAX,
            live_estimate: u64::MAX,
            block_size: 64,
            ..BinSnapshot::default()
        };
        assert_eq!(
            overflowing.alloc_bytes_info(),
            Err(IntegerUnitError::Overflow)
        );
        assert_eq!(
            overflowing.requested_bytes_info(),
            Err(IntegerUnitError::Overflow)
        );
        assert_eq!(
            overflowing.live_bytes_info(),
            Err(IntegerUnitError::Overflow)
        );

        #[cfg(target_pointer_width = "64")]
        {
            let max_stride = BinSnapshot {
                block_size: u32::MAX as usize,
                ..BinSnapshot::default()
            };
            assert_eq!(max_stride.block_bytes(), Some(BlockBytes::new(u32::MAX)));

            let too_wide = BinSnapshot {
                block_size: (u32::MAX as usize) + 1,
                ..BinSnapshot::default()
            };
            assert_eq!(too_wide.block_bytes(), None);
        }
    }
}
