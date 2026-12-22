//! Reading a snapshot from the live allocator.

use super::types::MemoryStats;
use crate::LocalAllocatorSelector;

/// Returns current Mnemosyne allocator memory counters for a specific policy
/// and backend.
///
/// `P` must be the policy the caller allocates with — an application using
/// `MnemosyneAllocator<HardenedPolicy>` passes `HardenedPolicy` here. Each
/// `(backend, encryption mode)` pair owns a separate thread allocator cache
/// (ADR 0001), so naming the wrong policy reports a different allocator's
/// counters rather than failing (ADR 0008).
pub fn memory_stats_generic<
    P: crate::AllocPolicy + mnemosyne_local::selector_traits::PolicySlotSelection<B>,
    B: mnemosyne_arena::HasSegmentPool + LocalAllocatorSelector<B>,
>() -> MemoryStats {
    let backend = mnemosyne_backend::backend_memory_stats();
    let arena = mnemosyne_arena::arena_memory_stats::<B>();
    let local = mnemosyne_local::thread_allocator_stats::<P, B>();
    MemoryStats {
        current_mapped_bytes: backend.current_mapped_bytes,
        peak_mapped_bytes: backend.peak_mapped_bytes,
        map_calls: backend.map_calls,
        unmap_calls: backend.unmap_calls,
        page_reset_calls: backend.page_reset_calls,
        page_reset_bytes: backend.page_reset_bytes,
        decommit_bytes: backend.decommit_bytes,
        guard_install_calls: backend.guard_install_calls,
        guard_install_bytes: backend.guard_install_bytes,
        retained_free_segments: arena.retained_free_segments,
        max_retained_free_segments: arena.max_retained_free_segments,
        retained_free_bytes: arena.retained_free_bytes,
        purged_segments: arena.purged_segments,
        purge_calls: arena.purge_calls,
        purged_bytes: arena.purged_bytes,
        reset_segments: arena.reset_segments,
        reset_calls: arena.reset_calls,
        retained_huge_blocks: arena.retained_huge_blocks,
        retained_huge_bytes: arena.retained_huge_bytes,
        current_thread_live_allocations: local.current_thread_live_allocations,
        current_thread_owned_segments: local.current_thread_owned_segments,
        cross_thread_reclaimed_blocks: local.cross_thread_reclaimed_blocks,
        page_refills: local.page_refills,
        recycled_pages: local.recycled_pages,
        fresh_pages: local.fresh_pages,
        fresh_segments: local.fresh_segments,
        orphan_segments_adopted: local.orphan_segments_adopted,
        recycle_sweeps: local.recycle_sweeps,
        size_class_occupancy: local.size_class_occupancy,
    }
}

/// Returns current Mnemosyne allocator memory counters for the default
/// `Mnemosyne` allocator.
///
/// `Mnemosyne` is `MnemosyneAllocator<StandardPolicy>`'s shorthand, and this is
/// `memory_stats_generic::<StandardPolicy, _>`'s. A process installing any
/// other policy calls the generic form with that policy, or it reads a
/// different allocator's counters.
pub fn memory_stats() -> MemoryStats {
    memory_stats_generic::<crate::StandardPolicy, mnemosyne_backend::MemoryBackendWrapper>()
}

/// Returns a JSON representation of the current memory statistics and
/// per-size-bin counters as an owned `String`.
///
/// Uses the default Standard policy and CPU backend. Use
/// [`memory_stats_json_generic`] for a different policy or backend.
///
/// The output is a single JSON object suitable for structured logging,
/// dashboards, or diagnostic endpoints.  No external dependencies are
/// required: the JSON is hand-rolled so this function is available in
/// `no_std + alloc` contexts.
///
/// # Output shape
///
/// ```json
/// {
///   "current_mapped_bytes": 2097152,
///   "peak_mapped_bytes": 4194304,
///   ...
///   "bins": [
///     {"block_size": 16, "alloc_count": 1024, "dealloc_count": 1023, "live_estimate": 1},
///     ...
///   ]
/// }
/// ```
pub fn memory_stats_json() -> alloc::string::String {
    memory_stats_json_generic::<crate::StandardPolicy, mnemosyne_backend::MemoryBackendWrapper>()
}

/// Returns current allocator statistics as JSON for the selected policy and backend.
///
/// The calling-thread counters use the selected allocator slot. Segment-pool
/// counters use the selected backend. OS counters and allocation bins are
/// process-wide, and concurrent updates may be observed between reads.
pub fn memory_stats_json_generic<
    P: crate::AllocPolicy + mnemosyne_local::selector_traits::PolicySlotSelection<B>,
    B: mnemosyne_arena::HasSegmentPool + LocalAllocatorSelector<B>,
>() -> alloc::string::String {
    let stats = memory_stats_generic::<P, B>();
    let bins = mnemosyne_local::all_bin_snapshots();
    let (allocated, requested) = bins
        .iter()
        .fold((0u64, 0u64), |(allocated, requested), bin| {
            (
                allocated.saturating_add(bin.alloc_bytes),
                requested.saturating_add(bin.requested_bytes),
            )
        });
    let fragmentation = super::reporting::internal_fragmentation(allocated, requested);
    let reset_gen = mnemosyne_local::reset_generation_count();
    let mut json = stats.to_json_with_bins(&bins);
    json.pop();
    // Keep the older pool telemetry keys as aliases of the captured fields.
    let _ = ::core::fmt::Write::write_fmt(
        &mut json,
        core::format_args!(
            r#","pool_retained":{},"pool_purged":{},"pool_purge_calls":{},
             "pool_reset_segments":{},"pool_reset_calls":{},
             "huge_retained_blocks":{},"huge_retained_bytes":{},
             "total_requested_bytes":{},"total_internal_fragmentation":{:.4},
             "reset_generation":{},
             "policy_name":"{}","mitigation_flags":{},"policy_fingerprint":{}}}"#,
            stats.retained_free_segments,
            stats.purged_segments,
            stats.purge_calls,
            stats.reset_segments,
            stats.reset_calls,
            stats.retained_huge_blocks,
            stats.retained_huge_bytes,
            requested,
            fragmentation,
            reset_gen,
            P::POLICY_NAME,
            P::MITIGATION_FLAGS,
            P::POLICY_FINGERPRINT,
        ),
    );
    json
}
