//! Accelerator tile and on-chip SRAM budget accounting (atlas ADR 0002).
//!
//! NPUs, TPUs, FPGAs, and dataflow ASICs expose compiler-managed on-chip
//! SRAM/VMEM/BRAM scratchpads that are **not host-allocatable**. This module
//! is the `no_std`, dependency-free, `const` companion to
//! [`crate::KernelResourceBudget`]: it quantifies how much SRAM a tiled
//! workload consumes per tile and computes resident-tile occupancy bounds.

use crate::{ActivationBytes, ScratchBytes, SramCapacityBytes, TileBytes, WeightBytes};

/// On-chip SRAM/scratchpad requirements for one tiled accelerator dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AcceleratorTileBudget {
    activation_bytes_per_tile: ActivationBytes,
    weight_bytes_per_tile: WeightBytes,
    scratch_bytes_per_tile: ScratchBytes,
    tile_elements: u32,
}

/// Result of intersecting an [`AcceleratorTileBudget`] with a unit's on-chip
/// SRAM and concurrent-tile capacity.
///
/// `u32::MAX` means "unconstrained by this resource" (either zero requirement
/// or unreported capacity), matching [`crate::OccupancyLimits`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SramOccupancyLimits {
    /// Resident tiles per unit limited by on-chip SRAM bytes.
    pub by_sram: u32,
    /// Resident tiles per unit limited by hardware concurrent-tile slots.
    pub by_tiles: u32,
}

impl SramOccupancyLimits {
    /// Binding constraint: the minimum of SRAM and concurrent-tile limits.
    ///
    /// Returns `u32::MAX` only when both dimensions are unconstrained.
    #[must_use]
    #[inline]
    pub const fn tiles_per_unit(self) -> u32 {
        if self.by_sram < self.by_tiles {
            self.by_sram
        } else {
            self.by_tiles
        }
    }
}

impl SramCapacityBytes {
    /// Per-unit SRAM bound, or `None` for an unknown capacity or zero demand.
    /// A known, saturated bound stays `Some(u32::MAX)`.
    #[inline]
    #[must_use]
    pub const fn resident_tiles(self, per_tile: TileBytes) -> Option<u32> {
        let Some(capacity) = self.reported() else {
            return None;
        };
        let Some(tiles) = capacity.get().checked_div(per_tile.get()) else {
            return None;
        };
        Some(if tiles > u32::MAX as usize {
            u32::MAX
        } else {
            tiles as u32
        })
    }
}

impl AcceleratorTileBudget {
    /// Construct a tile budget. Returns `None` when `tile_elements == 0`.
    ///
    /// ```compile_fail,E0308
    /// use mnemosyne_core::{AcceleratorTileBudget, ActivationBytes, ScratchBytes, WeightBytes};
    /// let _ = AcceleratorTileBudget::new(WeightBytes::ZERO, ActivationBytes::ZERO, ScratchBytes::ZERO, 1);
    /// ```
    ///
    /// ```compile_fail,E0308
    /// use mnemosyne_core::AcceleratorTileBudget;
    /// fn wrong(count: usize) { let _ = AcceleratorTileBudget::new(count, count, count, 1); }
    /// ```
    #[must_use]
    #[inline]
    pub const fn new(
        activation_bytes_per_tile: ActivationBytes,
        weight_bytes_per_tile: WeightBytes,
        scratch_bytes_per_tile: ScratchBytes,
        tile_elements: u32,
    ) -> Option<Self> {
        if tile_elements == 0 {
            return None;
        }
        Some(Self {
            activation_bytes_per_tile,
            weight_bytes_per_tile,
            scratch_bytes_per_tile,
            tile_elements,
        })
    }

    /// Activation SRAM bytes per tile.
    #[must_use]
    #[inline]
    pub const fn activation_bytes_per_tile(self) -> ActivationBytes {
        self.activation_bytes_per_tile
    }

    /// Weight SRAM bytes per tile.
    #[must_use]
    #[inline]
    pub const fn weight_bytes_per_tile(self) -> WeightBytes {
        self.weight_bytes_per_tile
    }

    /// Scratch/accumulator SRAM bytes per tile.
    #[must_use]
    #[inline]
    pub const fn scratch_bytes_per_tile(self) -> ScratchBytes {
        self.scratch_bytes_per_tile
    }

    /// Logical elements processed per tile.
    #[must_use]
    #[inline]
    pub const fn tile_elements(self) -> u32 {
        self.tile_elements
    }

    /// Total SRAM bytes required per tile, returning `None` on overflow.
    #[must_use]
    #[inline]
    pub const fn total_sram_bytes_per_tile(self) -> Option<TileBytes> {
        match self.checked_total() {
            Some(total) => Some(TileBytes::new(total)),
            None => None,
        }
    }

    #[inline]
    // Keep the checked sum scalar until the final role conversion.
    const fn checked_total(self) -> Option<usize> {
        let partial = match self
            .activation_bytes_per_tile
            .get()
            .checked_add(self.weight_bytes_per_tile.get())
        {
            Some(v) => v,
            None => return None,
        };
        partial.checked_add(self.scratch_bytes_per_tile.get())
    }

    /// Resident tiles per unit limited by `unit_sram_bytes`.
    ///
    /// Returns `0` when the combined per-tile SRAM footprint overflows `usize`;
    /// returns `u32::MAX` when either capacity or per-tile requirement is zero.
    #[must_use]
    #[inline]
    pub const fn tiles_limited_by_sram(self, unit_sram_bytes: SramCapacityBytes) -> u32 {
        let per_tile = match self.checked_total() {
            Some(v) => TileBytes::new(v),
            None => return 0,
        };
        match unit_sram_bytes.resident_tiles(per_tile) {
            Some(n) => n,
            None => u32::MAX,
        }
    }

    /// Resident tiles per unit limited by hardware concurrent-tile slots.
    #[must_use]
    #[inline]
    pub const fn tiles_limited_by_cores(self, max_resident_tiles: u32) -> u32 {
        if max_resident_tiles == 0 {
            u32::MAX
        } else {
            max_resident_tiles
        }
    }

    /// Intersect this tile budget with one compute unit's SRAM and slot limits.
    #[must_use]
    #[inline]
    pub const fn sram_occupancy(
        self,
        unit_sram_bytes: SramCapacityBytes,
        max_resident_tiles: u32,
    ) -> SramOccupancyLimits {
        SramOccupancyLimits {
            by_sram: self.tiles_limited_by_sram(unit_sram_bytes),
            by_tiles: self.tiles_limited_by_cores(max_resident_tiles),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_budget_rejects_zero_elements_and_computes_occupancy() {
        assert!(
            AcceleratorTileBudget::new(
                ActivationBytes::new(1024),
                WeightBytes::new(1024),
                ScratchBytes::new(0),
                0
            )
            .is_none()
        );

        let budget = AcceleratorTileBudget::new(
            ActivationBytes::new(4096),
            WeightBytes::new(8192),
            ScratchBytes::new(4096),
            256,
        )
        .expect("valid budget");
        assert_eq!(
            budget.total_sram_bytes_per_tile(),
            Some(TileBytes::new(16_384))
        );

        // 128 KiB SRAM / 16 KiB per tile = 8 tiles; core cap = 6 -> 6.
        let limits = budget.sram_occupancy(SramCapacityBytes::new(128 * 1024), 6);
        assert_eq!(limits.by_sram, 8);
        assert_eq!(limits.by_tiles, 6);
        assert_eq!(limits.tiles_per_unit(), 6);

        // Unreported capacities surface as u32::MAX.
        let unknown = budget.sram_occupancy(SramCapacityBytes::UNKNOWN, 0);
        assert_eq!(unknown.tiles_per_unit(), u32::MAX);

        // Overflowing sum cannot fit any tile.
        let overflow = AcceleratorTileBudget::new(
            ActivationBytes::new(usize::MAX),
            WeightBytes::new(1),
            ScratchBytes::new(0),
            64,
        )
        .expect("valid elements");
        assert_eq!(overflow.total_sram_bytes_per_tile(), None);
        assert_eq!(
            overflow.tiles_limited_by_sram(SramCapacityBytes::new(1024)),
            0
        );
    }
}
