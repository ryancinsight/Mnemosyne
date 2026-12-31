//! Thread-local cache allocation and deallocation routing.

#![no_std]
#![deny(missing_docs)]
// The `nightly_tls` feature requests the ELF/PE `#[thread_local]` accessor.
// The unstable path is compiled only when the active compiler is nightly;
// stable builds, including `--all-features`, use the portable TLS provider.
#![cfg_attr(nightly_tls_active, feature(thread_local))]

extern crate std;

#[cfg(miri)]
pub mod miri_cleanup;

#[cfg(miri)]
pub use miri_cleanup::miri_cleanup_pools;

pub mod local_alloc;
pub mod per_cpu;
pub mod tls;

// Phase 4 instrumentation probe. Opt-in via the `dealloc-probe`
// Cargo feature; production builds compile the module out and pay
// zero cost in `thread_free`.
#[cfg(feature = "dealloc-probe")]
pub mod dealloc_counters;

/// Per-size-class allocation telemetry.
///
/// Process-wide `alloc_count`, `dealloc_count`, and `alloc_bytes` per size
/// class. The fast path updates bounded per-thread counters and batches
/// relaxed atomic updates, avoiding a shared cache-line RMW per alloc/free.
/// Snapshots flush the calling thread; other threads may retain at most one
/// partial batch per direct-mapped counter until another operation or thread
/// teardown flushes it. Use [`bin_stats::bin_snapshot`] or
/// [`bin_stats::all_bin_snapshots`] to read snapshots for profiling and
/// fragmentation monitoring.
pub mod bin_stats;

mod alloc;
mod free;
mod free_helpers;
mod options;
mod realloc;
pub mod tls_slot;
mod usable_size;
mod validation;

#[cfg(test)]
mod tests;

pub use alloc::{thread_alloc, thread_alloc_layout, thread_alloc_zeroed_layout};
pub use bin_stats::{
    BinSnapshot, all_bin_snapshots, alloc_distribution, bin_snapshot, flush_tls_stats,
    hottest_class, reset_bin_stats, reset_generation_count, summary_line, total_alloc_count,
    total_internal_fragmentation, total_live_bytes, total_requested_bytes,
};
pub use free::{thread_free, thread_free_layout};
pub use local_alloc::{
    QuiescentMaintenanceReport, SizeClassOccupancy, ThreadAllocator, ThreadAllocatorStats,
};

/// Returns `true` if the calling thread has an initialized thread-local
/// allocator for backend `B` under either the standard/secure or hardened slot.
///
/// Performs only null-pointer checks against TLS and never initializes an
/// unused allocator slot.
#[inline]
pub fn has_initialized_local_allocator<
    B: mnemosyne_arena::HasSegmentPool + LocalAllocatorSelector<B>,
>() -> bool
where
    mnemosyne_core::policy::HardenedPolicy: PolicySlotSelection<B>,
{
    !<B as LocalAllocatorSelector<B>>::get_allocator_ptr_raw().is_null()
        || !<B as LocalAllocatorSelector<B>>::get_allocator_ptr_raw_for_policy::<
            mnemosyne_core::policy::HardenedPolicy,
        >()
        .is_null()
}

/// Runs quiescent thread-local maintenance for backend `B` across every
/// initialized policy slot (`StandardPolicy`/`SecurePolicy` and
/// `HardenedPolicy`) on the calling thread.
///
/// Designed for cooperative runtimes (such as Moirai worker idle hooks):
/// - Zero-cost fast path (TLS null-pointer checks only) when the thread has not
///   allocated through `B`.
/// - Drains pending cross-thread frees across all owned segments (including
///   reactivating drained full pages on `current_segment`), resets the hot-path
///   defrag counter, releases empty non-current segments to the global pool,
///   and flushes per-thread telemetry when work was reclaimed.
#[inline]
pub fn quiescent_thread_maintenance<
    B: mnemosyne_arena::HasSegmentPool + LocalAllocatorSelector<B>,
>() -> QuiescentMaintenanceReport
where
    mnemosyne_core::policy::HardenedPolicy: PolicySlotSelection<B>,
{
    let mut report = QuiescentMaintenanceReport::default();

    if !<B as LocalAllocatorSelector<B>>::get_allocator_ptr_raw().is_null()
        && let Some(std_report) = <B as LocalAllocatorSelector<B>>::with_allocator(|alloc| {
            // SAFETY: `with_allocator` holds this thread's exclusive non-reentrant
            // borrow of its `ThreadAllocator<B>` for the duration of the closure.
            unsafe { alloc.periodic_defragmentation_sweep_summary() }
        })
    {
        report.blocks_reclaimed += std_report.blocks_reclaimed;
        report.pages_reactivated += std_report.pages_reactivated;
        report.segments_released += std_report.segments_released;
    }

    if !<B as LocalAllocatorSelector<B>>::get_allocator_ptr_raw_for_policy::<
        mnemosyne_core::policy::HardenedPolicy,
    >()
    .is_null()
        && let Some(hardened_report) = <B as LocalAllocatorSelector<B>>::with_allocator_for_policy::<
            mnemosyne_core::policy::HardenedPolicy,
            _,
        >(|alloc| {
            // SAFETY: `with_allocator_for_policy` holds this thread's exclusive
            // non-reentrant borrow of its hardened `ThreadAllocator<B>`.
            unsafe { alloc.periodic_defragmentation_sweep_summary() }
        })
    {
        report.blocks_reclaimed += hardened_report.blocks_reclaimed;
        report.pages_reactivated += hardened_report.pages_reactivated;
        report.segments_released += hardened_report.segments_released;
    }

    if report.blocks_reclaimed > 0 || report.segments_released > 0 {
        crate::bin_stats::flush_tls_stats();
    }
    report
}
pub use realloc::thread_realloc;
pub use selector_traits::{LocalAllocatorSelector, PolicySlotSelection};
pub use tls_slot::LocalAllocatorSlot;
#[cfg(nightly_tls_active)]
pub use tls_slot::{ThreadExitReclaim, arm_thread_exit};
pub use usable_size::{thread_allocator_stats, usable_size};

// Root duplicates of the `internal` seam, kept as deprecated forwarders until
// Mnemosyne 0.19.0. A `#[deprecated]` on a `pub use` warns no one, so each is
// a wrapper with the original signature.
mod deprecated_root;
#[expect(
    deprecated,
    reason = "keeps the deprecated root paths until Mnemosyne 0.19.0 removes them"
)]
#[doc(hidden)]
pub use deprecated_root::{
    do_local_free_internal, do_local_free_internal_policy, free_large_or_huge_raw,
    initialize_allocated_bytes, poison_freed_bytes, small_realloc_fits_existing_class,
};

#[doc(hidden)]
pub mod internal;

/// Hooks for tests and benchmarks that reset this crate's global state.
///
/// Present only with the `test-hooks` feature (which also enables
/// `mnemosyne-prof/test-hooks`), so a default build carries no reset that
/// re-arms environment parsing under a running allocator.
#[cfg(feature = "test-hooks")]
pub mod test_hooks {
    /// Resets the options flag and every tuning value to its default, and the
    /// profiler with them.
    #[inline]
    pub fn reset_options_for_testing() {
        crate::options::reset_options_state();
    }
}

mod selector;
pub mod selector_traits;
