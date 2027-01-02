//! Lock-free memory-domain budget and pressure accounting (`no_std`).
//!
//! Unified-memory devices (host CPU, integrated GPUs, on-die NPUs, Apple
//! Silicon) share [`MemoryDomainId::HOST_UNIFIED`] so concurrent subsystems
//! regulate aggregate pressure against one ceiling rather than oversubscribing
//! per device. Discrete accelerators carry disjoint domain IDs derived from
//! PCIe BDF addresses or explicit raw identifiers.

use core::cell::Cell;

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

/// Thread-local one-sided cached credit window over an [`AtomicDomainBudget`].
///
/// Reservations satisfied by locally cached credit and releases that keep
/// cached credit at or below `2 * quantum` avoid atomic updates on the shared
/// counter. When local credit runs short, the cache refills at least one
/// `quantum` and falls back to the exact deficit when headroom is tight. Under
/// [`DomainPressure::High`] or [`DomainPressure::Critical`], releases shed all
/// cached credit alongside the released bytes immediately.
///
/// Dropping the cache flushes any remaining local credit back to the backing
/// budget. Because it stores a [`Cell`], this type does not implement [`Sync`]
/// and cannot be shared across threads.
///
/// ```compile_fail,E0277
/// use mnemosyne_core::DomainBudgetCache;
/// fn assert_sync<T: Sync>() {}
/// fn check<'a>() {
///     assert_sync::<DomainBudgetCache<'a>>();
/// }
/// ```
#[derive(Debug)]
pub struct DomainBudgetCache<'a> {
    budget: &'a AtomicDomainBudget,
    quantum: u64,
    max_cached: u64,
    local_credit: Cell<u64>,
}

impl<'a> DomainBudgetCache<'a> {
    /// Default refill and high-watermark quantum (64 KiB).
    pub const DEFAULT_QUANTUM_BYTES: ReservationBytes = ReservationBytes::new(64 * 1024);

    /// Construct a cache using [`Self::DEFAULT_QUANTUM_BYTES`].
    #[must_use]
    pub const fn new(budget: &'a AtomicDomainBudget) -> Self {
        Self::with_quantum(budget, Self::DEFAULT_QUANTUM_BYTES)
    }

    /// Construct a cache with a caller-specified `quantum`.
    ///
    /// A zero quantum is normalized to `1` byte so refills always make progress.
    #[must_use]
    pub const fn with_quantum(budget: &'a AtomicDomainBudget, quantum: ReservationBytes) -> Self {
        let raw = quantum.get();
        let normalized = if raw == 0 { 1 } else { raw };
        Self {
            budget,
            quantum: normalized,
            max_cached: normalized.saturating_mul(2),
            local_credit: Cell::new(0),
        }
    }

    /// Reserve `bytes`, serving from local credit when possible.
    ///
    /// On a cache miss, attempts to refill `max(deficit, quantum)` from the
    /// backing [`AtomicDomainBudget`], falling back to the exact `deficit` if
    /// the larger refill does not fit below the hard limit. Returns `None`
    /// without altering local credit when admission fails.
    #[must_use]
    pub fn try_reserve(&self, bytes: ReservationBytes) -> Option<ReservationBytes> {
        let req = bytes.get();
        if req == 0 {
            return Some(ReservationBytes::ZERO);
        }
        let local = self.local_credit.get();
        if req <= local {
            self.local_credit.set(local - req);
            return Some(bytes);
        }
        let deficit = req - local;
        let refill = deficit.max(self.quantum);
        let granted = if self
            .budget
            .try_reserve(ReservationBytes::new(refill))
            .is_some()
        {
            refill
        } else if refill > deficit
            && self
                .budget
                .try_reserve(ReservationBytes::new(deficit))
                .is_some()
        {
            deficit
        } else {
            return None;
        };
        // Remaining credit equals `local + granted - req == granted - deficit`.
        self.local_credit.set(granted - deficit);
        Some(bytes)
    }

    /// Release `bytes` back to the cache, shedding to the backing budget as needed.
    ///
    /// Under [`DomainPressure::High`] or [`DomainPressure::Critical`], all
    /// locally cached credit is flushed immediately alongside `bytes`. Under
    /// lower pressure, credit above `2 * quantum` returns the excess while
    /// retaining one `quantum` locally.
    pub fn release(&self, bytes: ReservationBytes) {
        let rel = bytes.get();
        if rel == 0 {
            return;
        }
        let prev_local = self.local_credit.get();
        if self.budget.pressure() >= DomainPressure::High {
            self.local_credit.set(0);
            if let Some(sum) = prev_local.checked_add(rel) {
                self.budget.release(ReservationBytes::new(sum));
            } else {
                if prev_local > 0 {
                    self.budget.release(ReservationBytes::new(prev_local));
                }
                self.budget.release(ReservationBytes::new(rel));
            }
            return;
        }
        if let Some(total) = prev_local.checked_add(rel) {
            if total <= self.max_cached {
                self.local_credit.set(total);
                return;
            }
            self.local_credit.set(self.quantum);
            self.budget
                .release(ReservationBytes::new(total - self.quantum));
        } else {
            self.local_credit.set(self.quantum);
            if prev_local >= self.quantum {
                let excess = prev_local - self.quantum;
                if excess > 0 {
                    self.budget.release(ReservationBytes::new(excess));
                }
                self.budget.release(ReservationBytes::new(rel));
            } else {
                // `prev_local + rel > u64::MAX >= quantum`, so `rel > retain_from_rel`.
                let retain_from_rel = self.quantum - prev_local;
                self.budget
                    .release(ReservationBytes::new(rel - retain_from_rel));
            }
        }
    }

    /// Return all locally cached credit to the backing [`AtomicDomainBudget`].
    pub fn flush(&self) {
        let credit = self.local_credit.replace(0);
        if credit > 0 {
            self.budget.release(ReservationBytes::new(credit));
        }
    }

    /// Unused credit currently held locally by this cache.
    #[must_use]
    #[inline]
    pub fn cached_headroom(&self) -> HeadroomBytes {
        HeadroomBytes::new(self.local_credit.get())
    }

    /// Normalized refill quantum in bytes (always at least `1`).
    #[must_use]
    #[inline]
    pub const fn quantum(&self) -> ReservationBytes {
        ReservationBytes::new(self.quantum)
    }

    /// Return the [`MemoryDomainId`] governed by the backing budget.
    #[must_use]
    #[inline]
    pub fn domain(&self) -> MemoryDomainId {
        self.budget.domain()
    }

    /// Return the current [`DomainPressure`] reported by the backing budget.
    #[must_use]
    #[inline]
    pub fn pressure(&self) -> DomainPressure {
        self.budget.pressure()
    }
}

impl Drop for DomainBudgetCache<'_> {
    fn drop(&mut self) {
        self.flush();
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

    #[test]
    fn cache_fast_path_pins_global_counter_to_one_quantum() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(500),
                hard_limit_bytes: HardLimitBytes::new(1000),
            },
        );
        let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(100));
        assert_eq!(cache.domain(), MemoryDomainId::HOST_UNIFIED);
        assert_eq!(cache.pressure(), DomainPressure::Normal);
        assert_eq!(cache.quantum(), ReservationBytes::new(100));

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(40)),
            Some(ReservationBytes::new(40))
        );
        assert_eq!(budget.reserved_bytes().get(), 100);
        assert_eq!(cache.cached_headroom().get(), 60);

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(60)),
            Some(ReservationBytes::new(60))
        );
        assert_eq!(budget.reserved_bytes().get(), 100);
        assert_eq!(cache.cached_headroom().get(), 0);

        cache.release(ReservationBytes::new(30));
        assert_eq!(budget.reserved_bytes().get(), 100);
        assert_eq!(cache.cached_headroom().get(), 30);

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(25)),
            Some(ReservationBytes::new(25))
        );
        assert_eq!(budget.reserved_bytes().get(), 100);
        assert_eq!(cache.cached_headroom().get(), 5);

        cache.release(ReservationBytes::new(95));
        assert_eq!(budget.reserved_bytes().get(), 100);
        assert_eq!(cache.cached_headroom().get(), 100);

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(100)),
            Some(ReservationBytes::new(100))
        );
        cache.release(ReservationBytes::new(100));
        assert_eq!(budget.reserved_bytes().get(), 100);
        assert_eq!(cache.cached_headroom().get(), 100);

        let budget_exact = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(500),
                hard_limit_bytes: HardLimitBytes::new(1000),
            },
        );
        let cache_exact =
            DomainBudgetCache::with_quantum(&budget_exact, ReservationBytes::new(100));
        assert_eq!(
            cache_exact.try_reserve(ReservationBytes::new(200)),
            Some(ReservationBytes::new(200))
        );
        assert_eq!(budget_exact.reserved_bytes().get(), 200);
        // Reaching `2 * quantum` stays local; only strictly exceeding flushes.
        cache_exact.release(ReservationBytes::new(200));
        assert_eq!(budget_exact.reserved_bytes().get(), 200);
        assert_eq!(cache_exact.cached_headroom().get(), 200);
    }

    #[test]
    fn cache_falls_back_to_exact_deficit_at_hard_limit() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(80),
                hard_limit_bytes: HardLimitBytes::new(100),
            },
        );
        let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(64));

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(60)),
            Some(ReservationBytes::new(60))
        );
        assert_eq!(budget.reserved_bytes().get(), 64);
        assert_eq!(cache.cached_headroom().get(), 4);

        // Deficit 36 fits below 100 even though quantum 64 does not.
        assert_eq!(
            cache.try_reserve(ReservationBytes::new(40)),
            Some(ReservationBytes::new(40))
        );
        assert_eq!(budget.reserved_bytes().get(), 100);
        assert_eq!(cache.cached_headroom().get(), 0);
        assert_eq!(cache.pressure(), DomainPressure::Critical);
        assert_eq!(cache.try_reserve(ReservationBytes::new(1)), None);

        // Failed admission leaves previously cached credit intact.
        let budget2 = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(80),
                hard_limit_bytes: HardLimitBytes::new(100),
            },
        );
        let cache2 = DomainBudgetCache::with_quantum(&budget2, ReservationBytes::new(64));
        assert_eq!(
            cache2.try_reserve(ReservationBytes::new(50)),
            Some(ReservationBytes::new(50))
        );
        assert_eq!(cache2.cached_headroom().get(), 14);
        assert_eq!(cache2.try_reserve(ReservationBytes::new(55)), None);
        assert_eq!(cache2.cached_headroom().get(), 14);
        assert_eq!(budget2.reserved_bytes().get(), 64);
    }

    #[test]
    fn cache_high_watermark_flushes_excess_and_retains_one_quantum() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(500),
                hard_limit_bytes: HardLimitBytes::new(1000),
            },
        );
        let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(50));

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(150)),
            Some(ReservationBytes::new(150))
        );
        assert_eq!(budget.reserved_bytes().get(), 150);
        assert_eq!(cache.cached_headroom().get(), 0);

        cache.release(ReservationBytes::new(100));
        assert_eq!(cache.cached_headroom().get(), 100);
        assert_eq!(budget.reserved_bytes().get(), 150);

        // 101 > 2 * 50 keeps 50 locally and returns 51.
        cache.release(ReservationBytes::new(1));
        assert_eq!(cache.cached_headroom().get(), 50);
        assert_eq!(budget.reserved_bytes().get(), 99);

        cache.release(ReservationBytes::new(49));
        assert_eq!(cache.cached_headroom().get(), 99);
        assert_eq!(budget.reserved_bytes().get(), 99);
        drop(cache);
        assert_eq!(budget.reserved_bytes().get(), 0);
    }

    #[test]
    fn cache_sheds_immediately_under_high_and_critical_pressure() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(50),
                hard_limit_bytes: HardLimitBytes::new(100),
            },
        );
        let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(20));

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(15)),
            Some(ReservationBytes::new(15))
        );
        assert_eq!(cache.cached_headroom().get(), 5);
        assert!(budget.try_reserve(ReservationBytes::new(30)).is_some());
        assert_eq!(budget.pressure(), DomainPressure::High);

        cache.release(ReservationBytes::new(15));
        assert_eq!(cache.cached_headroom().get(), 0);
        assert_eq!(budget.reserved_bytes().get(), 30);

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(15)),
            Some(ReservationBytes::new(15))
        );
        assert_eq!(cache.cached_headroom().get(), 5);
        assert!(budget.try_reserve(ReservationBytes::new(50)).is_some());
        assert_eq!(budget.pressure(), DomainPressure::Critical);

        cache.release(ReservationBytes::new(15));
        assert_eq!(cache.cached_headroom().get(), 0);
        assert_eq!(budget.reserved_bytes().get(), 80);
    }

    #[test]
    fn cache_drop_and_flush_return_all_credit() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(500),
                hard_limit_bytes: HardLimitBytes::new(1000),
            },
        );
        {
            let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(64));
            assert_eq!(
                cache.try_reserve(ReservationBytes::new(10)),
                Some(ReservationBytes::new(10))
            );
            assert_eq!(cache.cached_headroom().get(), 54);
            assert_eq!(budget.reserved_bytes().get(), 64);

            cache.flush();
            assert_eq!(cache.cached_headroom().get(), 0);
            assert_eq!(budget.reserved_bytes().get(), 10);

            cache.flush();
            assert_eq!(cache.cached_headroom().get(), 0);
            assert_eq!(budget.reserved_bytes().get(), 10);

            cache.release(ReservationBytes::new(10));
            assert_eq!(cache.cached_headroom().get(), 10);
            assert_eq!(budget.reserved_bytes().get(), 10);
        }
        assert_eq!(budget.reserved_bytes().get(), 0);
    }

    #[test]
    fn cache_zero_requests_and_zero_quantum_behave_safely() {
        let budget = AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy::unlimited(),
        );
        let default_cache = DomainBudgetCache::new(&budget);
        assert_eq!(
            default_cache.quantum(),
            DomainBudgetCache::DEFAULT_QUANTUM_BYTES
        );
        assert_eq!(default_cache.domain(), MemoryDomainId::HOST_UNIFIED);
        assert_eq!(default_cache.pressure(), DomainPressure::Normal);

        let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::ZERO);
        assert_eq!(cache.quantum(), ReservationBytes::new(1));
        assert_eq!(
            cache.try_reserve(ReservationBytes::ZERO),
            Some(ReservationBytes::ZERO)
        );
        cache.release(ReservationBytes::ZERO);
        assert_eq!(budget.reserved_bytes().get(), 0);
        assert_eq!(cache.cached_headroom().get(), 0);

        assert_eq!(
            cache.try_reserve(ReservationBytes::new(1)),
            Some(ReservationBytes::new(1))
        );
        assert_eq!(budget.reserved_bytes().get(), 1);
        assert_eq!(cache.cached_headroom().get(), 0);
        cache.release(ReservationBytes::new(1));
        assert_eq!(cache.cached_headroom().get(), 1);
        drop(cache);
        assert_eq!(budget.reserved_bytes().get(), 0);
    }

    #[test]
    fn cache_release_handles_u64_overflow_without_losing_bytes() {
        // Non-shed path (Elevated < High), `prev_local > quantum`.
        {
            let budget = AtomicDomainBudget::new(
                MemoryDomainId::HOST_UNIFIED,
                DomainBudgetPolicy::unlimited(),
            );
            assert!(
                budget
                    .try_reserve(ReservationBytes::new(u64::MAX - 1))
                    .is_some()
            );
            assert_eq!(budget.pressure(), DomainPressure::Elevated);
            let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(10));
            cache.local_credit.set(u64::MAX - 5);
            cache.release(ReservationBytes::new(10));
            assert_eq!(cache.cached_headroom().get(), 10);
            assert_eq!(budget.reserved_bytes().get(), 4);
            cache.local_credit.set(0);
        }

        // Non-shed path, `prev_local == quantum`.
        {
            let budget = AtomicDomainBudget::new(
                MemoryDomainId::HOST_UNIFIED,
                DomainBudgetPolicy::unlimited(),
            );
            assert!(
                budget
                    .try_reserve(ReservationBytes::new(u64::MAX - 1))
                    .is_some()
            );
            let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(10));
            cache.local_credit.set(10);
            cache.release(ReservationBytes::new(u64::MAX - 5));
            assert_eq!(cache.cached_headroom().get(), 10);
            assert_eq!(budget.reserved_bytes().get(), 4);
            cache.local_credit.set(0);
        }

        // Non-shed path, `prev_local < quantum`.
        {
            let budget = AtomicDomainBudget::new(
                MemoryDomainId::HOST_UNIFIED,
                DomainBudgetPolicy::unlimited(),
            );
            assert!(
                budget
                    .try_reserve(ReservationBytes::new(u64::MAX - 1))
                    .is_some()
            );
            let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(10));
            cache.local_credit.set(4);
            cache.release(ReservationBytes::new(u64::MAX - 2));
            assert_eq!(cache.cached_headroom().get(), 10);
            assert_eq!(budget.reserved_bytes().get(), 7);
            cache.local_credit.set(0);
        }

        // Saturating `max_cached` (`quantum = u64::MAX`) with Normal pressure.
        {
            let budget = AtomicDomainBudget::new(
                MemoryDomainId::HOST_UNIFIED,
                DomainBudgetPolicy::unlimited(),
            );
            assert!(budget.try_reserve(ReservationBytes::new(100)).is_some());
            assert_eq!(budget.pressure(), DomainPressure::Normal);
            let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(u64::MAX));
            cache.local_credit.set(10);
            cache.release(ReservationBytes::new(u64::MAX - 5));
            assert_eq!(cache.cached_headroom().get(), u64::MAX);
            assert_eq!(budget.reserved_bytes().get(), 95);
            cache.local_credit.set(0);
        }

        // High-pressure shed path with overflowing `prev_local + rel`.
        {
            let budget = AtomicDomainBudget::new(
                MemoryDomainId::HOST_UNIFIED,
                DomainBudgetPolicy {
                    soft_limit_bytes: SoftLimitBytes::new(u64::MAX - 10),
                    hard_limit_bytes: HardLimitBytes::new(u64::MAX),
                },
            );
            assert!(
                budget
                    .try_reserve(ReservationBytes::new(u64::MAX - 1))
                    .is_some()
            );
            assert_eq!(budget.pressure(), DomainPressure::High);
            let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(10));
            cache.local_credit.set(u64::MAX - 3);
            cache.release(ReservationBytes::new(10));
            assert_eq!(cache.cached_headroom().get(), 0);
            assert_eq!(budget.reserved_bytes().get(), 0);
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn concurrent_caches_respect_hard_limit_and_flush_on_drop() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as StdOrdering};
        use std::thread;
        use std::vec::Vec;

        const HARD_LIMIT: u64 = 1024;
        let budget = Arc::new(AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(768),
                hard_limit_bytes: HardLimitBytes::new(HARD_LIMIT),
            },
        ));
        let live_granted = Arc::new(AtomicU64::new(0));
        let violated = Arc::new(AtomicBool::new(false));

        let handles: Vec<_> = (0_u64..4)
            .map(|tid| {
                let budget = Arc::clone(&budget);
                let live_granted = Arc::clone(&live_granted);
                let violated = Arc::clone(&violated);
                thread::spawn(move || {
                    let cache = DomainBudgetCache::with_quantum(&budget, ReservationBytes::new(64));
                    let mut held = 0_u64;
                    for step in 0_u64..200 {
                        let req = 8 + ((tid * 13 + step * 7) % 96);
                        if let Some(granted) = cache.try_reserve(ReservationBytes::new(req)) {
                            assert_eq!(granted.get(), req);
                            let total_live = live_granted.fetch_add(req, StdOrdering::AcqRel) + req;
                            if total_live > HARD_LIMIT || budget.reserved_bytes().get() > HARD_LIMIT
                            {
                                violated.store(true, StdOrdering::Release);
                            }
                            held += req;
                        }
                        if step.is_multiple_of(3) && held > 0 {
                            let rel = held / 2;
                            if rel > 0 {
                                live_granted.fetch_sub(rel, StdOrdering::AcqRel);
                                cache.release(ReservationBytes::new(rel));
                                held -= rel;
                            }
                        }
                    }
                    if held > 0 {
                        live_granted.fetch_sub(held, StdOrdering::AcqRel);
                        cache.release(ReservationBytes::new(held));
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().expect("worker thread panicked");
        }
        assert!(!violated.load(StdOrdering::Acquire));
        assert_eq!(live_granted.load(StdOrdering::Acquire), 0);
        assert_eq!(budget.reserved_bytes().get(), 0);
    }
}
