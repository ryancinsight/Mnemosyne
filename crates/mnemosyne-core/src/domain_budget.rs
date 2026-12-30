//! Lock-free memory-domain budget and pressure accounting (`no_std`).
//!
//! Unified-memory devices (host CPU, integrated GPUs, on-die NPUs, Apple
//! Silicon) share [`MemoryDomainId::HOST_UNIFIED`] so concurrent subsystems
//! regulate aggregate pressure against one ceiling rather than oversubscribing
//! per device. Discrete accelerators carry disjoint domain IDs derived from
//! PCIe BDF addresses or explicit raw identifiers.

use crate::loom_shim::{AtomicU64, Ordering};
use crate::{
    DomainCapacityBytes, HardLimitBytes, HeadroomBytes, ReservationBytes, ReservedBytes,
    SoftLimitBytes,
};

/// Identifier for a physical memory pool subject to shared budget regulation.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MemoryDomainId(u64);

impl MemoryDomainId {
    /// Unified host DRAM domain shared across CPU, iGPU, and on-die NPU.
    pub const HOST_UNIFIED: Self = Self(0);

    /// Wrap a raw domain key.
    #[must_use]
    #[inline]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Return the raw domain key.
    #[must_use]
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// Return `true` when this domain is [`Self::HOST_UNIFIED`].
    #[must_use]
    #[inline]
    pub const fn is_host_unified(self) -> bool {
        self.0 == 0
    }

    /// Construct a discrete domain ID from a PCIe bus/device/function address.
    ///
    /// Bit 63 is set so PCI-derived domains never collide with
    /// [`Self::HOST_UNIFIED`].
    #[must_use]
    pub const fn from_pci_bdf(domain: u32, bus: u8, device: u8, function: u8) -> Self {
        let domain_bits = (domain as u64) & 0x007F_FFFF_FFFF;
        Self(
            (1_u64 << 63)
                | (domain_bits << 24)
                | ((bus as u64) << 16)
                | ((device as u64) << 8)
                | (function as u64),
        )
    }
}

/// Memory-pressure tier derived from a domain's reserved bytes and policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DomainPressure {
    /// Utilization is comfortably below the soft limit.
    Normal,
    /// Utilization is at or above 70% of the soft limit.
    Elevated,
    /// Utilization has reached the soft limit (below hard limit).
    High,
    /// Utilization has reached or exceeded the hard limit.
    Critical,
}

/// Soft and hard byte admission limits for a [`MemoryDomainId`].
///
/// ```compile_fail,E0308
/// use mnemosyne_core::{DomainBudgetPolicy, HardLimitBytes, SoftLimitBytes};
/// let _ = DomainBudgetPolicy {
///     soft_limit_bytes: HardLimitBytes::new(100),
///     hard_limit_bytes: SoftLimitBytes::new(80),
/// };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomainBudgetPolicy {
    /// Threshold at which pressure becomes [`DomainPressure::High`].
    pub soft_limit_bytes: SoftLimitBytes,
    /// Ceiling beyond which [`AtomicDomainBudget::try_reserve`] refuses new bytes.
    pub hard_limit_bytes: HardLimitBytes,
}

impl DomainBudgetPolicy {
    /// Unbounded policy used when domain capacity is unreported.
    #[must_use]
    pub const fn unlimited() -> Self {
        Self {
            soft_limit_bytes: SoftLimitBytes::new(u64::MAX),
            hard_limit_bytes: HardLimitBytes::new(u64::MAX),
        }
    }

    /// Build a policy from integer percentages of `total_bytes`.
    ///
    /// Percentages are clamped to `0..=100`, and `soft_limit_bytes` is clamped
    /// to at most `hard_limit_bytes`.
    #[must_use]
    pub const fn from_capacity_fraction(
        total_bytes: DomainCapacityBytes,
        soft_percent: u8,
        hard_percent: u8,
    ) -> Self {
        let soft_pct = if soft_percent > 100 {
            100
        } else {
            soft_percent
        };
        let hard_pct = if hard_percent > 100 {
            100
        } else {
            hard_percent
        };
        let hard_limit_bytes = ((total_bytes.get() as u128) * (hard_pct as u128) / 100) as u64;
        let raw_soft = ((total_bytes.get() as u128) * (soft_pct as u128) / 100) as u64;
        let soft_limit_bytes = if raw_soft > hard_limit_bytes {
            hard_limit_bytes
        } else {
            raw_soft
        };
        Self {
            soft_limit_bytes: SoftLimitBytes::new(soft_limit_bytes),
            hard_limit_bytes: HardLimitBytes::new(hard_limit_bytes),
        }
    }
}

/// Lock-free atomic reservation counter enforcing a [`DomainBudgetPolicy`].
#[derive(Debug)]
pub struct AtomicDomainBudget {
    domain: MemoryDomainId,
    policy: DomainBudgetPolicy,
    reserved: AtomicU64,
}

impl AtomicDomainBudget {
    const fn normalized(mut policy: DomainBudgetPolicy) -> DomainBudgetPolicy {
        if policy.soft_limit_bytes.get() > policy.hard_limit_bytes.get() {
            policy.soft_limit_bytes = SoftLimitBytes::new(policy.hard_limit_bytes.get());
        }
        policy
    }

    /// Construct a new domain budget initialized to zero reserved bytes.
    #[cfg(not(mnemosyne_loom))]
    #[must_use]
    pub const fn new(domain: MemoryDomainId, policy: DomainBudgetPolicy) -> Self {
        Self {
            domain,
            policy: Self::normalized(policy),
            reserved: AtomicU64::new(0),
        }
    }

    /// Loom's instrumented counter requires runtime construction.
    #[cfg(mnemosyne_loom)]
    #[must_use]
    pub fn new(domain: MemoryDomainId, policy: DomainBudgetPolicy) -> Self {
        Self {
            domain,
            policy: Self::normalized(policy),
            reserved: AtomicU64::new(0),
        }
    }

    /// Return the regulated [`MemoryDomainId`].
    #[must_use]
    #[inline]
    pub const fn domain(&self) -> MemoryDomainId {
        self.domain
    }

    /// Return this budget's admission policy.
    #[must_use]
    #[inline]
    pub const fn policy(&self) -> DomainBudgetPolicy {
        self.policy
    }

    /// Atomically reserve `bytes` when doing so stays within `hard_limit_bytes`.
    ///
    /// Returns the new total reserved bytes on success, or `None` when the
    /// request overflows or exceeds the hard ceiling.
    ///
    /// ```compile_fail,E0308
    /// use mnemosyne_core::{AtomicDomainBudget, DomainCapacityBytes};
    /// fn wrong(b: &AtomicDomainBudget) { b.try_reserve(DomainCapacityBytes::new(1)); }
    /// ```
    ///
    /// ```compile_fail,E0308
    /// use mnemosyne_core::AtomicDomainBudget;
    /// fn wrong(b: &AtomicDomainBudget) { b.try_reserve(1_u64); }
    /// ```
    pub fn try_reserve(&self, bytes: ReservationBytes) -> Option<ReservedBytes> {
        let bytes = bytes.get();
        if bytes == 0 {
            return Some(self.reserved_bytes());
        }
        self.reserved
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                let next = current.checked_add(bytes)?;
                (next <= self.policy.hard_limit_bytes.get()).then_some(next)
            })
            .ok()
            .map(|prev| ReservedBytes::new(prev + bytes))
    }

    /// Release `bytes` back to the domain (saturating at zero).
    pub fn release(&self, bytes: ReservationBytes) {
        let bytes = bytes.get();
        if bytes == 0 {
            return;
        }
        let _ = self
            .reserved
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(bytes))
            });
    }

    /// Current reserved byte count.
    #[must_use]
    #[inline]
    pub fn reserved_bytes(&self) -> ReservedBytes {
        ReservedBytes::new(self.reserved.load(Ordering::Acquire))
    }

    /// Remaining headroom below `hard_limit_bytes`.
    #[must_use]
    #[inline]
    pub fn available_before_hard_limit(&self) -> HeadroomBytes {
        HeadroomBytes::new(
            self.policy
                .hard_limit_bytes
                .get()
                .saturating_sub(self.reserved_bytes().get()),
        )
    }

    /// Current [`DomainPressure`] classification.
    #[must_use]
    pub fn pressure(&self) -> DomainPressure {
        let reserved = self.reserved_bytes().get();
        if reserved >= self.policy.hard_limit_bytes.get() {
            return DomainPressure::Critical;
        }
        if reserved >= self.policy.soft_limit_bytes.get() {
            return DomainPressure::High;
        }
        let elevated = ((self.policy.soft_limit_bytes.get() as u128) * 70 / 100) as u64;
        if reserved > 0 && reserved >= elevated {
            DomainPressure::Elevated
        } else {
            DomainPressure::Normal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_domain_budget_tracks_pressure_and_enforces_hard_limit() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy::from_capacity_fraction(DomainCapacityBytes::new(1000), 50, 80),
        );
        assert!(budget.domain().is_host_unified());
        assert_eq!(budget.pressure(), DomainPressure::Normal);
        assert_eq!(budget.available_before_hard_limit().get(), 800);

        assert_eq!(
            budget.try_reserve(ReservationBytes::new(360)),
            Some(ReservedBytes::new(360))
        );
        assert_eq!(budget.pressure(), DomainPressure::Elevated);

        assert_eq!(
            budget.try_reserve(ReservationBytes::new(200)),
            Some(ReservedBytes::new(560))
        );
        assert_eq!(budget.pressure(), DomainPressure::High);

        assert_eq!(budget.try_reserve(ReservationBytes::new(300)), None);
        assert_eq!(budget.reserved_bytes().get(), 560);

        assert_eq!(
            budget.try_reserve(ReservationBytes::new(240)),
            Some(ReservedBytes::new(800))
        );
        assert_eq!(budget.pressure(), DomainPressure::Critical);

        budget.release(ReservationBytes::new(800));
        assert_eq!(budget.reserved_bytes().get(), 0);
        assert_eq!(budget.pressure(), DomainPressure::Normal);
    }

    #[test]
    fn pci_domain_ids_are_distinct_from_host_unified() {
        let a = MemoryDomainId::from_pci_bdf(0, 1, 0, 0);
        let b = MemoryDomainId::from_pci_bdf(0, 2, 0, 0);
        assert!(!a.is_host_unified());
        assert_ne!(a, b);
    }

    #[test]
    fn zero_reserved_stays_normal_with_tiny_soft_limit() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(1),
                hard_limit_bytes: HardLimitBytes::new(10),
            },
        );
        assert_eq!(budget.pressure(), DomainPressure::Normal);
    }

    #[test]
    fn inverted_policy_clamps_soft_limit_to_hard_limit() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(1000),
                hard_limit_bytes: HardLimitBytes::new(500),
            },
        );
        assert_eq!(budget.policy().soft_limit_bytes.get(), 500);
        assert_eq!(budget.policy().hard_limit_bytes.get(), 500);
    }
}
