//! M:N multiplexed event-driven maintenance classes (ADR 0015).
//!
//! Zero-sized, statically dispatched maintenance tags driven by
//! [`ShardWakeMask`] event bits so runtime idle hooks (such as Moirai's
//! ADR-0051 scheduler loop) avoid fixed 500 ms timer polling and separate
//! per-device decay threads.

use mnemosyne_core::quantity::{Byte, Information, IntegerUnitError};
use mnemosyne_core::{AllocPolicy, ReclaimedBytes, ShardWakeMask, WakeBatch, WakeEvent};

mod private {
    pub trait Sealed {}
}

/// Result of a multiplexed maintenance pass.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct MaintenanceReport {
    /// Bytes unmapped back to the OS across segments and huge blocks.
    pub reclaimed: ReclaimedBytes,
    /// Number of 64 KiB empty pages reset or decommitted inside partially-live
    /// orphan segments.
    pub pages_reset: usize,
    /// Whether the maintenance class executed.
    pub ran: bool,
}

impl MaintenanceReport {
    /// Returns [`Self::reclaimed`] as an exact [`Information<usize>`].
    ///
    /// # Errors
    ///
    /// Returns [`IntegerUnitError::Overflow`] if `reclaimed * 8` overflows `usize`.
    #[inline]
    pub fn reclaimed_info(&self) -> Result<Information<usize>, IntegerUnitError> {
        Information::<usize>::try_from_unit::<Byte>(self.reclaimed.get())
    }
}

/// Sealed ZST tag describing a statically dispatched maintenance class.
pub trait MaintenanceClass: private::Sealed + Copy + 'static {
    /// Bitmask of [`WakeEvent`] flags that trigger this class.
    const TRIGGER_EVENTS: u64;

    /// Executes the maintenance class for the drained `events`.
    fn execute<P: AllocPolicy>(events: WakeBatch) -> MaintenanceReport;
}

/// Two-tier warm-preserving pool decay class (`DecayDue`, `OrphanAvailable`,
/// `DomainPressureHigh`). Currently delegates to the full maintenance path
/// (orphan sweep plus policy-aware two-tier pool decay), matching
/// [`FullMaintenanceClass`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PoolDecayClass;

impl private::Sealed for PoolDecayClass {}

impl MaintenanceClass for PoolDecayClass {
    const TRIGGER_EVENTS: u64 = WakeEvent::DecayDue.bit()
        | WakeEvent::OrphanAvailable.bit()
        | WakeEvent::DomainPressureHigh.bit();

    fn execute<P: AllocPolicy>(events: WakeBatch) -> MaintenanceReport {
        let warm = if events.has_event(WakeEvent::DomainPressureHigh) {
            0
        } else {
            P::SEGMENT_POOL_WARM_THRESHOLD
        };
        let (released, pages_reset) = crate::control::run_full_maintenance(warm);
        MaintenanceReport {
            reclaimed: ReclaimedBytes::new(released),
            pages_reset,
            ran: true,
        }
    }
}

/// Orphan-pool drain and per-page reset class (`OrphanAvailable`,
/// `DomainPressureHigh`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OrphanSweepClass;

impl private::Sealed for OrphanSweepClass {}

impl MaintenanceClass for OrphanSweepClass {
    const TRIGGER_EVENTS: u64 =
        WakeEvent::OrphanAvailable.bit() | WakeEvent::DomainPressureHigh.bit();

    fn execute<P: AllocPolicy>(_events: WakeBatch) -> MaintenanceReport {
        let (released, pages_reset) = crate::control::run_orphan_sweep();
        MaintenanceReport {
            reclaimed: ReclaimedBytes::new(released),
            pages_reset,
            ran: true,
        }
    }
}

/// Combined orphan sweep (with per-page reset) and policy-aware two-tier pool
/// decay (`DecayDue`, `OrphanAvailable`, `DomainPressureHigh`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FullMaintenanceClass;

impl private::Sealed for FullMaintenanceClass {}

impl MaintenanceClass for FullMaintenanceClass {
    const TRIGGER_EVENTS: u64 = WakeEvent::DecayDue.bit()
        | WakeEvent::OrphanAvailable.bit()
        | WakeEvent::DomainPressureHigh.bit();

    fn execute<P: AllocPolicy>(events: WakeBatch) -> MaintenanceReport {
        PoolDecayClass::execute::<P>(events)
    }
}

/// Runs maintenance class `C` only when `wake` carries a matching event bit.
///
/// Uses [`ShardWakeMask::take_events_matching`] so all 60 size-class wake bits
/// and unrelated event bits (such as [`WakeEvent::DeviceFenceReady`]) stay
/// untouched.
#[must_use]
#[inline]
pub fn run_multiplexed_maintenance<C: MaintenanceClass, P: AllocPolicy>(
    wake: &ShardWakeMask,
) -> Option<MaintenanceReport> {
    if !wake.has_pending() {
        return None;
    }
    let batch = wake.take_events_matching(C::TRIGGER_EVENTS);
    if batch.is_empty() {
        return None;
    }
    Some(C::execute::<P>(batch))
}
