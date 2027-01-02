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

pub use alloc::{
    thread_alloc, thread_alloc_layout, thread_alloc_layout_zeroed, thread_alloc_request,
    thread_alloc_sized, thread_alloc_typed, thread_alloc_zeroed_sized, thread_alloc_zeroed_typed,
};
pub use bin_stats::{
    BinSnapshot, all_bin_snapshots, alloc_distribution, bin_snapshot, bin_stats_enabled,
    flush_tls_stats, hottest_class, reset_bin_stats, reset_generation_count, set_bin_stats_enabled,
    summary_line, total_alloc_count, total_internal_fragmentation, total_live_bytes,
    total_requested_bytes,
};
pub use free::{thread_free, thread_free_layout, thread_free_sized, thread_free_typed};
pub use local_alloc::{SizeClassOccupancy, ThreadAllocator, ThreadAllocatorStats};
pub use realloc::thread_realloc;
pub use selector_traits::{LocalAllocatorSelector, PolicySlotSelection};
pub use tls_slot::LocalAllocatorSlot;
#[cfg(nightly_tls_active)]
#[expect(
    deprecated,
    reason = "re-exports the deprecated two-argument form for callers of 0.14.0"
)]
pub use tls_slot::arm_thread_exit;
#[cfg(nightly_tls_active)]
pub use tls_slot::{ThreadExitReclaim, arm_thread_exit_clearing};
pub use usable_size::{
    thread_allocator_stats, try_usable_size, try_usable_size_checked, usable_size,
};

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
