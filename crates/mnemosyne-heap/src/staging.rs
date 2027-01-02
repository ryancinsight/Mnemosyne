//! NUMA-aware staging hints and RAII unified-domain pressure reservations.

use mnemosyne_core::{AtomicDomainBudget, DomainBudgetCache, ReservationBytes};
use themis::{MemoryTier, NumaNodeId, PlacementHint};

use crate::tier::tier_for;

/// Policy selecting DMA staging placement hints for cross-device transfers.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NumaStagingPolicy;

impl NumaStagingPolicy {
    /// Choose a [`PlacementHint`] for staging bytes transferred to or from a
    /// device attached to `preferred_numa`.
    ///
    /// Returns [`PlacementHint::Tier`]`(MemoryTier::HostPinned)` when pinned
    /// DMA staging is supported, [`PlacementHint::Numa`] when a host NUMA node
    /// is known, or [`PlacementHint::Current`] otherwise.
    #[must_use]
    pub const fn staging_hint(
        preferred_numa: Option<NumaNodeId>,
        supports_pinned: bool,
    ) -> PlacementHint {
        if supports_pinned {
            PlacementHint::Tier(MemoryTier::HostPinned)
        } else if let Some(node) = preferred_numa {
            PlacementHint::Numa(node)
        } else {
            PlacementHint::Current
        }
    }

    /// Resolve the concrete [`MemoryTier`] corresponding to
    /// [`Self::staging_hint`].
    #[must_use]
    pub const fn resolved_tier(
        preferred_numa: Option<NumaNodeId>,
        supports_pinned: bool,
    ) -> MemoryTier {
        tier_for(Self::staging_hint(preferred_numa, supports_pinned))
    }
}

/// RAII reservation held against an [`AtomicDomainBudget`] (e.g.
/// [`mnemosyne_core::MemoryDomainId::HOST_UNIFIED`]).
///
/// Rejects non-host-allocatable tiers and automatically releases reserved bytes
/// on drop.
#[derive(Debug)]
pub struct UnifiedDomainReservation<'a> {
    budget: &'a AtomicDomainBudget,
    bytes: ReservationBytes,
}

impl<'a> UnifiedDomainReservation<'a> {
    /// Try to reserve `bytes` for `tier` against `budget`.
    ///
    /// Returns `None` when `tier` is budgeted-only (`Registers` / `SharedMem`)
    /// or when admitting `bytes` would exceed the domain's hard limit.
    #[must_use]
    pub fn try_new(
        budget: &'a AtomicDomainBudget,
        tier: MemoryTier,
        bytes: ReservationBytes,
    ) -> Option<Self> {
        if !tier.is_host_allocatable() {
            return None;
        }
        budget.try_reserve(bytes)?;
        Some(Self { budget, bytes })
    }

    /// Reserved byte count held by this guard.
    #[must_use]
    #[inline]
    pub const fn bytes(&self) -> ReservationBytes {
        self.bytes
    }

    /// Explicitly release the reserved bytes early.
    pub fn release(self) {
        drop(self);
    }
}

impl Drop for UnifiedDomainReservation<'_> {
    fn drop(&mut self) {
        self.budget.release(self.bytes);
    }
}

/// RAII reservation held against a thread-local [`DomainBudgetCache`].
///
/// Rejects non-host-allocatable tiers (Atlas ADR 0002) and returns reserved
/// bytes to the local cache on drop so steady-state reserve/release pairs stay
/// inside the cache window without shared atomic updates.
#[derive(Debug)]
pub struct CachedDomainReservation<'cache, 'budget> {
    cache: &'cache DomainBudgetCache<'budget>,
    bytes: ReservationBytes,
}

impl<'cache, 'budget> CachedDomainReservation<'cache, 'budget> {
    /// Try to reserve `bytes` for `tier` through `cache`.
    ///
    /// Returns `None` when `tier` is budgeted-only (`Registers` / `SharedMem`)
    /// or when admitting `bytes` would exceed the domain's hard limit.
    #[must_use]
    pub fn try_new(
        cache: &'cache DomainBudgetCache<'budget>,
        tier: MemoryTier,
        bytes: ReservationBytes,
    ) -> Option<Self> {
        if !tier.is_host_allocatable() {
            return None;
        }
        cache.try_reserve(bytes)?;
        Some(Self { cache, bytes })
    }

    /// Reserved byte count held by this guard.
    #[must_use]
    #[inline]
    pub const fn bytes(&self) -> ReservationBytes {
        self.bytes
    }

    /// Explicitly release the reserved bytes early.
    pub fn release(self) {
        drop(self);
    }
}

impl Drop for CachedDomainReservation<'_, '_> {
    fn drop(&mut self) {
        self.cache.release(self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mnemosyne_core::{DomainBudgetPolicy, DomainCapacityBytes, DomainPressure, MemoryDomainId};

    #[test]
    fn staging_policy_prefers_pinned_then_numa_then_current() {
        assert_eq!(
            NumaStagingPolicy::staging_hint(Some(NumaNodeId::new(1)), true),
            PlacementHint::Tier(MemoryTier::HostPinned)
        );
        assert_eq!(
            NumaStagingPolicy::staging_hint(Some(NumaNodeId::new(1)), false),
            PlacementHint::Numa(NumaNodeId::new(1))
        );
        assert_eq!(
            NumaStagingPolicy::staging_hint(None, false),
            PlacementHint::Current
        );
        assert_eq!(
            NumaStagingPolicy::resolved_tier(Some(NumaNodeId::new(0)), true),
            MemoryTier::HostPinned
        );
    }

    #[test]
    fn unified_domain_reservation_rejects_budget_tiers_and_releases_on_drop() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy::from_capacity_fraction(DomainCapacityBytes::new(1000), 50, 80),
        );
        assert!(
            UnifiedDomainReservation::try_new(
                &budget,
                MemoryTier::Registers,
                ReservationBytes::new(16)
            )
            .is_none()
        );
        assert!(
            UnifiedDomainReservation::try_new(
                &budget,
                MemoryTier::SharedMem,
                ReservationBytes::new(16)
            )
            .is_none()
        );

        {
            let guard = UnifiedDomainReservation::try_new(
                &budget,
                MemoryTier::Dram,
                ReservationBytes::new(600),
            )
            .expect("reserve 600 bytes");
            assert_eq!(guard.bytes(), ReservationBytes::new(600));
            assert_eq!(budget.pressure(), DomainPressure::High);
            assert!(
                UnifiedDomainReservation::try_new(
                    &budget,
                    MemoryTier::Dram,
                    ReservationBytes::new(300)
                )
                .is_none()
            );
        }
        assert_eq!(budget.reserved_bytes().get(), 0);
        assert_eq!(budget.pressure(), DomainPressure::Normal);
    }

    #[test]
    fn explicit_release_preserves_other_holders() {
        let b = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy::unlimited(),
        );
        let first =
            UnifiedDomainReservation::try_new(&b, MemoryTier::Dram, ReservationBytes::new(7))
                .expect("small guard");
        let second = UnifiedDomainReservation::try_new(
            &b,
            MemoryTier::Dram,
            ReservationBytes::new(u64::MAX - 7),
        )
        .expect("remaining bytes");
        assert!(
            UnifiedDomainReservation::try_new(&b, MemoryTier::Dram, ReservationBytes::new(1))
                .is_none()
        );
        assert_eq!(b.reserved_bytes().get(), u64::MAX);
        second.release();
        assert_eq!(b.reserved_bytes().get(), 7);
        drop(first);
        assert_eq!(b.reserved_bytes().get(), 0);
    }

    #[test]
    fn cached_domain_reservation_rejects_budget_tiers_and_reuses_quantum() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy::from_capacity_fraction(DomainCapacityBytes::new(1000), 50, 80),
        );
        {
            let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(128));
            assert!(
                CachedDomainReservation::try_new(
                    &cache,
                    MemoryTier::Registers,
                    ReservationBytes::new(16)
                )
                .is_none()
            );
            assert!(
                CachedDomainReservation::try_new(
                    &cache,
                    MemoryTier::SharedMem,
                    ReservationBytes::new(16)
                )
                .is_none()
            );
            assert_eq!(budget.reserved_bytes().get(), 0);
            assert_eq!(cache.cached_headroom().get(), 0);

            {
                let outer = CachedDomainReservation::try_new(
                    &cache,
                    MemoryTier::Dram,
                    ReservationBytes::new(48),
                )
                .expect("outer cached reservation");
                assert_eq!(outer.bytes(), ReservationBytes::new(48));
                assert_eq!(budget.reserved_bytes().get(), 128);
                assert_eq!(cache.cached_headroom().get(), 80);

                {
                    let inner = CachedDomainReservation::try_new(
                        &cache,
                        MemoryTier::HostPinned,
                        ReservationBytes::new(64),
                    )
                    .expect("inner cached reservation");
                    assert_eq!(inner.bytes(), ReservationBytes::new(64));
                    assert_eq!(budget.reserved_bytes().get(), 128);
                    assert_eq!(cache.cached_headroom().get(), 16);
                    inner.release();
                }

                assert_eq!(budget.reserved_bytes().get(), 128);
                assert_eq!(cache.cached_headroom().get(), 80);

                let reused = CachedDomainReservation::try_new(
                    &cache,
                    MemoryTier::Dram,
                    ReservationBytes::new(80),
                )
                .expect("reused cached reservation");
                assert_eq!(budget.reserved_bytes().get(), 128);
                assert_eq!(cache.cached_headroom().get(), 0);
                drop(reused);
            }

            assert_eq!(budget.reserved_bytes().get(), 128);
            assert_eq!(cache.cached_headroom().get(), 128);
        }

        assert_eq!(budget.reserved_bytes().get(), 0);
        assert_eq!(budget.pressure(), DomainPressure::Normal);
    }
}
