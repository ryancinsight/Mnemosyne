//! Purge, reset, and decay operations on the retained pools.

/// Purges the global segment pool for a specific backend, releasing all retained/cached segments back to the OS.
pub fn purge_generic<B: mnemosyne_arena::HasSegmentPool>() {
    // SAFETY: Purging the segment pool releases only free segments that are
    // no longer actively referenced by any thread allocator cache.
    unsafe {
        mnemosyne_arena::purge_segment_pool::<B>();
    }
}

/// Purges the global segment pool, releasing all retained/cached segments back to the OS.
pub fn purge() {
    purge_generic::<mnemosyne_backend::MemoryBackendWrapper>();
}

/// Asks the OS to drop the physical backing of every retained standard free
/// segment for a specific backend without removing them from the cache.
///
/// Use this as a lighter-weight RSS-reduction knob than `purge`: the
/// standard segment cache stays warm so subsequent small allocations skip the
/// OS mapping syscall, while the resident memory footprint of idle segments
/// drops to the kernel's demand-fault baseline. The separate huge-allocation
/// cache is not reset by this operation.
pub fn reset_generic<B: mnemosyne_arena::HasSegmentPool>() {
    // SAFETY: reset_segment_pool drains the retained pool, issues
    // page_reset on each segment's mapping, and pushes them back into
    // the cache; no segment is released or accessed by another path.
    unsafe {
        mnemosyne_arena::reset_segment_pool::<B>();
    }
}

/// Asks the OS to drop the physical backing of every retained standard free
/// segment without removing them from the cache.
///
/// The separate huge-allocation cache is not reset; use [`purge`] when both
/// cache families must be released.
pub fn reset() {
    reset_generic::<mnemosyne_backend::MemoryBackendWrapper>();
}

/// Purges the global segment pool while keeping `warm_threshold` committed
/// segments ready for immediate reuse.
///
/// Unlike [`purge`], which releases everything, this keeps the
/// `warm_threshold` most-recently-retained segments committed so that a
/// burst of allocations immediately following the purge avoids
/// `VirtualAlloc`/`mmap` round-trips.
///
/// Pass `P::SEGMENT_POOL_WARM_THRESHOLD` for policy-level guidance, or `0`
/// for the same behaviour as `purge`.
pub fn purge_lazy(warm_threshold: usize) {
    // SAFETY: purge_segment_pool_with_warm only touches segments the pool
    // owns exclusively.
    unsafe {
        mnemosyne_arena::purge_segment_pool_with_warm::<mnemosyne_backend::MemoryBackendWrapper>(
            warm_threshold,
        );
    }
}

/// Purges with `StandardPolicy::SEGMENT_POOL_WARM_THRESHOLD` warm segments kept.
///
/// A higher-level shortcut for `purge_lazy(StandardPolicy::SEGMENT_POOL_WARM_THRESHOLD)`.
pub fn purge_standard() {
    use mnemosyne_core::policy::AllocPolicy;
    purge_lazy(mnemosyne_core::policy::StandardPolicy::SEGMENT_POOL_WARM_THRESHOLD);
}

/// Triggers a manual background decay and defragmentation cycle across all active memory backends.
pub fn decay() {
    mnemosyne_decay::decay_step();
}

/// Triggers a policy-aware two-tier decay cycle across all active memory backends.
///
/// Retains up to `P::SEGMENT_POOL_WARM_THRESHOLD` segments in each pool with
/// their physical backing dropped via `page_reset` (when supported), unmaps
/// segments beyond the threshold and cached huge blocks, and returns the
/// reclaimed byte count.
pub fn decay_for_policy<P: mnemosyne_core::AllocPolicy>() -> mnemosyne_core::ReclaimedBytes {
    mnemosyne_decay::decay_step_for_policy::<P>()
}

/// Triggers a policy-aware decay cycle only when `wake` carries a reclamation event.
///
/// Leaves pending size-class wake bits intact. Returns `None` when no decay or
/// pressure event is pending.
pub fn decay_if_signaled<P: mnemosyne_core::AllocPolicy>(
    wake: &mnemosyne_core::ShardWakeMask,
) -> Option<mnemosyne_core::ReclaimedBytes> {
    mnemosyne_decay::decay_step_if_signaled::<P>(wake)
}

/// Runs event-driven idle maintenance for scheduler idle hooks (ADR 0015).
///
/// Fast-paths with a single relaxed load when `wake` is empty. Consumes only
/// maintenance event bits (`DecayDue`, `OrphanAvailable`, `DomainPressureHigh`),
/// leaving all size-class bits and unrelated events (such as
/// `DeviceFenceReady`) intact. When triggered, sweeps the calling thread's
/// already-initialized allocator (including resetting idle empty pages) without
/// lazily creating TLS state, then executes
/// [`mnemosyne_decay::FullMaintenanceClass`].
///
/// The calling-thread sweep is skipped when `P::ENABLE_FREE_LIST_ENCRYPTION`
/// is `true`, and the returned `MaintenanceReport::pages_reset` counts empty
/// pages reset during the global orphan sweep (not pages reset by the
/// calling thread's local sweep).
#[must_use]
pub fn run_idle_maintenance_if_signaled<P: mnemosyne_core::AllocPolicy>(
    wake: &mnemosyne_core::ShardWakeMask,
) -> Option<mnemosyne_decay::MaintenanceReport> {
    use mnemosyne_backend::MemoryBackendWrapper;
    use mnemosyne_decay::{FullMaintenanceClass, MaintenanceClass};
    use mnemosyne_local::LocalAllocatorSelector;

    if !wake.has_pending() {
        return None;
    }
    let batch = wake.take_events_matching(FullMaintenanceClass::TRIGGER_EVENTS);
    if batch.is_empty() {
        return None;
    }

    if !P::ENABLE_FREE_LIST_ENCRYPTION
        && !<MemoryBackendWrapper as LocalAllocatorSelector<MemoryBackendWrapper>>::get_allocator_ptr_raw()
            .is_null()
    {
        let _ = <MemoryBackendWrapper as LocalAllocatorSelector<MemoryBackendWrapper>>::with_allocator(
            // SAFETY: `with_allocator` grants exclusive access to this thread's
            // already-initialized allocator slot while guarded against re-entrancy.
            |alloc| unsafe {
                alloc.periodic_defragmentation_sweep();
            },
        );
    }

    Some(FullMaintenanceClass::execute::<P>(batch))
}
