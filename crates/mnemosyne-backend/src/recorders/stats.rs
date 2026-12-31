//! Telemetry and stats tracking for OS virtual memory mappings.
//!
//! Pure recorder counters and the per-concern unit tests for `record_*`.
//! The recorder is exposed as `pub(crate)` so sibling concern modules
//! ([`crate::mapping`], [`crate::guard`], [`crate::reset`]) can update
//! counters on confirmed OS outcomes; external consumers reach the
//! snapshot through [`backend_memory_stats`] and [`BackendMemoryStats`].

use core::sync::atomic::{AtomicUsize, Ordering};

#[cfg_attr(any(target_arch = "aarch64", target_arch = "x86_64"), repr(align(128)))]
#[cfg_attr(
    not(any(target_arch = "aarch64", target_arch = "x86_64")),
    repr(align(64))
)]
struct PaddedCounter(AtomicUsize);

impl PaddedCounter {
    const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }

    #[inline(always)]
    fn fetch_add(&self, val: usize, order: Ordering) -> usize {
        self.0.fetch_add(val, order)
    }

    #[inline(always)]
    fn fetch_sub(&self, val: usize, order: Ordering) -> usize {
        self.0.fetch_sub(val, order)
    }

    #[inline(always)]
    fn fetch_max(&self, val: usize, order: Ordering) -> usize {
        self.0.fetch_max(val, order)
    }

    #[inline(always)]
    fn load(&self, order: Ordering) -> usize {
        self.0.load(order)
    }
}

static CURRENT_MAPPED_BYTES: PaddedCounter = PaddedCounter::new();
static PEAK_MAPPED_BYTES: PaddedCounter = PaddedCounter::new();
static MAP_CALLS: PaddedCounter = PaddedCounter::new();
static UNMAP_CALLS: PaddedCounter = PaddedCounter::new();
static PAGE_RESET_CALLS: PaddedCounter = PaddedCounter::new();
static PAGE_RESET_BYTES: PaddedCounter = PaddedCounter::new();
static GUARD_INSTALL_CALLS: PaddedCounter = PaddedCounter::new();
static GUARD_INSTALL_BYTES: PaddedCounter = PaddedCounter::new();
static DECOMMIT_CALLS: PaddedCounter = PaddedCounter::new();
static DECOMMIT_BYTES: PaddedCounter = PaddedCounter::new();
/// Bytes decommitted with MADV_FREE (lazy, no IPI) — subset of DECOMMIT_BYTES.
static PURGE_BYTES: PaddedCounter = PaddedCounter::new();
static HUGEPAGE_HINT_CALLS: PaddedCounter = PaddedCounter::new();

/// Snapshot of OS mappings requested by Mnemosyne.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct BackendMemoryStats {
    /// Address space currently mapped from the OS, in bytes.
    ///
    /// Reserved address space, not resident memory: a range stays counted
    /// here after `page_reset` or `decommit` releases its physical
    /// backing, because the mapping itself is still held.
    pub current_mapped_bytes: usize,
    /// High-water mark of [`Self::current_mapped_bytes`].
    ///
    /// Retained because the instantaneous value hides transient peaks: a
    /// workload that maps and unmaps in bursts can sit near zero while
    /// having demanded far more at once.
    pub peak_mapped_bytes: usize,
    /// Number of successful map requests to the OS.
    ///
    /// Against [`Self::unmap_calls`], a persistent gap is expected rather
    /// than a leak: decay deliberately retains cold segments for reuse.
    pub map_calls: usize,
    /// Number of unmap requests attempted against the OS (includes failed calls).
    pub unmap_calls: usize,
    /// Number of `page_reset` calls that the OS confirmed.
    ///
    /// A reset releases the physical backing of an addressed range while
    /// keeping the virtual mapping intact, so this counter is independent
    /// of `unmap_calls` and `current_mapped_bytes` is not decremented.
    pub page_reset_calls: usize,
    /// Cumulative byte count passed to confirmed `page_reset` calls.
    pub page_reset_bytes: usize,
    /// Number of `make_guard` calls the OS confirmed.
    ///
    /// A guard install changes only the protection bits of an addressed
    /// range; the mapping remains reserved, so this counter is
    /// independent of `unmap_calls` and `current_mapped_bytes` is not
    /// decremented.
    pub guard_install_calls: usize,
    /// Cumulative byte count passed to confirmed `make_guard` calls.
    pub guard_install_bytes: usize,
    /// Number of `decommit` calls the OS confirmed.
    ///
    /// A decommit releases the commit charge / resident backing of an addressed
    /// range while keeping the reservation, so this counter is independent of
    /// `unmap_calls` and `current_mapped_bytes` is not decremented (the address
    /// space remains reserved until `deallocate`).
    pub decommit_calls: usize,
    /// Cumulative byte count passed to confirmed `decommit` calls (the commit
    /// charge / resident backing returned to the OS).
    pub decommit_bytes: usize,
    /// Subset of `decommit_bytes` that used `MADV_FREE` (lazy purge).
    ///
    /// On Linux ≥ 4.5, `decommit` prefers `MADV_FREE` over `MADV_DONTNEED`
    /// to avoid IPI broadcast storms during segment release. This counter
    /// tracks the lazy purge path separately from eager resets, matching the
    /// mimalloc `purged` / `reset` counter split. Zero on non-Linux targets.
    pub purged_bytes: usize,
    /// Number of huge-page hints issued to the OS for freshly mapped regions.
    ///
    /// Counts the decision to advise, not a confirmed kernel outcome: the
    /// hint is advisory, its return value is deliberately discarded, and a
    /// kernel that ignores it still produces a valid mapping — so the
    /// decision is the only thing the hint makes observable at all. Stays
    /// zero on every target that issues no hint (everything but Linux, and
    /// Linux under Miri), the same way `page_reset_calls` stays zero where
    /// `page_reset` is unsupported.
    pub hugepage_hint_calls: usize,
}

/// Non-generic SSOT for the common (calls += 1, bytes += size) recorder shape.
///
/// `record_page_reset`, `record_guard_install`, and `record_decommit` all
/// perform exactly these two relaxed increments; sharing the body removes the
/// duplication while keeping each public recorder a clearly-named function.
#[inline(always)]
fn record_counter_and_bytes(calls: &PaddedCounter, bytes: &PaddedCounter, size: usize) {
    calls.fetch_add(1, Ordering::Relaxed);
    bytes.fetch_add(size, Ordering::Relaxed);
}

#[inline]
pub(crate) fn record_map(size: usize) {
    MAP_CALLS.fetch_add(1, Ordering::Relaxed);
    let current = CURRENT_MAPPED_BYTES
        .fetch_add(size, Ordering::Relaxed)
        .wrapping_add(size);
    if current > PEAK_MAPPED_BYTES.load(Ordering::Relaxed) {
        PEAK_MAPPED_BYTES.fetch_max(current, Ordering::Relaxed);
    }
}

#[inline]
pub(crate) fn record_unmap(size: usize) {
    UNMAP_CALLS.fetch_add(1, Ordering::Relaxed);
    CURRENT_MAPPED_BYTES.fetch_sub(size, Ordering::Relaxed);
}

/// Records an attempted but failed OS release.
///
/// Increments only the call counter so `current_mapped_bytes` stays consistent
/// with the OS-side mapping set when the release call itself failed.
#[inline]
pub(crate) fn record_unmap_failure() {
    UNMAP_CALLS.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub(crate) fn record_page_reset(size: usize) {
    record_counter_and_bytes(&PAGE_RESET_CALLS, &PAGE_RESET_BYTES, size);
}

/// Records a confirmed guard-region install.
#[inline]
pub(crate) fn record_guard_install(size: usize) {
    record_counter_and_bytes(&GUARD_INSTALL_CALLS, &GUARD_INSTALL_BYTES, size);
}

/// Records a confirmed decommit.
#[inline]
pub(crate) fn record_decommit(size: usize) {
    record_counter_and_bytes(&DECOMMIT_CALLS, &DECOMMIT_BYTES, size);
}

/// Records a huge-page hint issued for a freshly mapped region.
///
/// Unlike the other recorders this takes no size and moves no byte counter:
/// the advice changes neither the mapping's extent nor its backing, so the
/// call count is the whole observable. Defined only where a hint is actually
/// issued, so a target that cannot advise has no unreachable recorder.
#[cfg(all(target_os = "linux", not(miri)))]
#[inline]
pub(crate) fn record_hugepage_hint() {
    HUGEPAGE_HINT_CALLS.fetch_add(1, Ordering::Relaxed);
}

/// Marks `size` bytes as having been decommitted via MADV_FREE (lazy purge).
///
/// Called by the Linux decommit path when it successfully uses MADV_FREE
/// rather than MADV_DONTNEED. Does NOT call `record_decommit` — the caller
/// (`reset::do_decommit`) handles the decommit_calls/decommit_bytes counters
/// centrally for all backends. This only tracks the subset that used the
/// lazy IPI-free path.
#[cfg(all(target_os = "linux", not(miri)))]
#[inline]
pub(crate) fn record_purge_only(size: usize) {
    PURGE_BYTES.fetch_add(size, Ordering::Relaxed);
}

/// Returns the current backend memory mapping counters.
///
/// The snapshot uses relaxed atomics because these counters are telemetry only:
/// allocator correctness never depends on cross-counter synchronization.
pub fn backend_memory_stats() -> BackendMemoryStats {
    BackendMemoryStats {
        current_mapped_bytes: CURRENT_MAPPED_BYTES.load(Ordering::Relaxed),
        peak_mapped_bytes: PEAK_MAPPED_BYTES.load(Ordering::Relaxed),
        map_calls: MAP_CALLS.load(Ordering::Relaxed),
        unmap_calls: UNMAP_CALLS.load(Ordering::Relaxed),
        page_reset_calls: PAGE_RESET_CALLS.load(Ordering::Relaxed),
        page_reset_bytes: PAGE_RESET_BYTES.load(Ordering::Relaxed),
        guard_install_calls: GUARD_INSTALL_CALLS.load(Ordering::Relaxed),
        guard_install_bytes: GUARD_INSTALL_BYTES.load(Ordering::Relaxed),
        decommit_calls: DECOMMIT_CALLS.load(Ordering::Relaxed),
        decommit_bytes: DECOMMIT_BYTES.load(Ordering::Relaxed),
        purged_bytes: PURGE_BYTES.load(Ordering::Relaxed),
        hugepage_hint_calls: HUGEPAGE_HINT_CALLS.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::test_support::lock_test;

    #[test]
    fn mapping_telemetry_tracks_deltas_and_peak() {
        let _guard = lock_test();
        let before = backend_memory_stats();
        let size = 4096;

        record_map(size);
        let during = backend_memory_stats();

        assert_eq!(
            during.current_mapped_bytes,
            before.current_mapped_bytes + size
        );
        assert_eq!(during.map_calls, before.map_calls + 1);
        assert_eq!(during.unmap_calls, before.unmap_calls);
        assert!(
            during.peak_mapped_bytes >= during.current_mapped_bytes,
            "peak {} below current {} after record_map",
            during.peak_mapped_bytes,
            during.current_mapped_bytes
        );
        assert!(
            during.peak_mapped_bytes >= before.peak_mapped_bytes,
            "peak {} below pre-map peak {}",
            during.peak_mapped_bytes,
            before.peak_mapped_bytes
        );

        record_unmap(size);
        let after = backend_memory_stats();

        assert_eq!(after.current_mapped_bytes, before.current_mapped_bytes);
        assert_eq!(after.map_calls, before.map_calls + 1);
        assert_eq!(after.unmap_calls, before.unmap_calls + 1);
        assert!(
            after.peak_mapped_bytes >= during.peak_mapped_bytes,
            "peak {} regressed below mid-cycle peak {}",
            after.peak_mapped_bytes,
            during.peak_mapped_bytes
        );
    }

    #[test]
    fn failed_release_increments_call_count_without_byte_delta() {
        let _guard = lock_test();
        let before = backend_memory_stats();
        let size = 4096;

        record_map(size);
        let mapped = backend_memory_stats();
        assert_eq!(
            mapped.current_mapped_bytes,
            before.current_mapped_bytes + size
        );

        // Simulate a failed OS release: the wrapper increments the call counter
        // but must not subtract bytes that remain mapped from the OS perspective.
        record_unmap_failure();
        let failed = backend_memory_stats();
        assert_eq!(failed.current_mapped_bytes, mapped.current_mapped_bytes);
        assert_eq!(failed.unmap_calls, mapped.unmap_calls + 1);
        assert_eq!(failed.map_calls, mapped.map_calls);

        record_unmap(size);
        let cleared = backend_memory_stats();
        assert_eq!(cleared.current_mapped_bytes, before.current_mapped_bytes);
    }

    #[test]
    fn page_reset_telemetry_increments_call_and_byte_counters_only() {
        let _guard = lock_test();
        // record_page_reset must increment both call and byte counters
        // without touching current_mapped_bytes, because a reset releases
        // physical backing while leaving the virtual mapping committed.
        let before = backend_memory_stats();
        let size = 8192;

        record_page_reset(size);
        let after = backend_memory_stats();

        assert_eq!(
            after.page_reset_calls,
            before.page_reset_calls + 1,
            "page_reset_calls counter did not advance"
        );
        assert_eq!(
            after.page_reset_bytes,
            before.page_reset_bytes + size,
            "page_reset_bytes counter did not advance by the reset size"
        );
        assert_eq!(
            after.current_mapped_bytes, before.current_mapped_bytes,
            "page_reset must not decrement current_mapped_bytes"
        );
        assert_eq!(
            after.unmap_calls, before.unmap_calls,
            "page_reset must not increment unmap_calls"
        );
    }

    #[test]
    fn decommit_telemetry_increments_call_and_byte_counters_only() {
        let _guard = lock_test();
        // record_decommit must increment both counters without touching
        // current_mapped_bytes (the reservation persists) or the unmap/reset
        // counters.
        let before = backend_memory_stats();
        let size = 64 * 1024;

        record_decommit(size);
        let after = backend_memory_stats();

        assert_eq!(
            after.decommit_calls,
            before.decommit_calls + 1,
            "decommit_calls counter did not advance"
        );
        assert_eq!(
            after.decommit_bytes,
            before.decommit_bytes + size,
            "decommit_bytes counter did not advance by the decommit size"
        );
        assert_eq!(
            after.current_mapped_bytes, before.current_mapped_bytes,
            "decommit must not decrement current_mapped_bytes (reservation persists)"
        );
        assert_eq!(after.unmap_calls, before.unmap_calls);
        assert_eq!(after.page_reset_calls, before.page_reset_calls);
    }

    /// The recorder is defined only where a hint is issued, so the test is
    /// scoped to the same targets as the function it covers.
    #[cfg(all(target_os = "linux", not(miri)))]
    #[test]
    fn hugepage_hint_telemetry_increments_only_its_own_call_counter() {
        let _guard = lock_test();
        // The hint carries no size and changes no mapping extent, so
        // record_hugepage_hint must move its own counter and nothing else.
        let before = backend_memory_stats();

        record_hugepage_hint();
        let after = backend_memory_stats();

        assert_eq!(
            after.hugepage_hint_calls,
            before.hugepage_hint_calls + 1,
            "hugepage_hint_calls counter did not advance"
        );
        assert_eq!(
            after.current_mapped_bytes, before.current_mapped_bytes,
            "an advisory hint must not move the mapped-byte accounting"
        );
        assert_eq!(after.map_calls, before.map_calls);
        assert_eq!(after.page_reset_calls, before.page_reset_calls);
        assert_eq!(after.decommit_calls, before.decommit_calls);
    }

    #[test]
    fn guard_telemetry_increments_call_and_byte_counters_only() {
        let _guard = lock_test();
        // record_guard_install must increment both counters without
        // perturbing current_mapped_bytes, page_reset, or unmap counters.
        let before = backend_memory_stats();
        let size = 4096;
        record_guard_install(size);
        let after = backend_memory_stats();
        assert_eq!(
            after.guard_install_calls,
            before.guard_install_calls + 1,
            "guard_install_calls counter did not advance"
        );
        assert_eq!(
            after.guard_install_bytes,
            before.guard_install_bytes + size,
            "guard_install_bytes counter did not advance by the guard size"
        );
        assert_eq!(
            after.current_mapped_bytes, before.current_mapped_bytes,
            "make_guard must not decrement current_mapped_bytes"
        );
        assert_eq!(after.page_reset_calls, before.page_reset_calls);
        assert_eq!(after.unmap_calls, before.unmap_calls);
    }
}
