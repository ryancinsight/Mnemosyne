//! Heap profiling runtime for the Mnemosyne allocator: user alloc/free trace
//! hooks, a Poisson heap sampler, and an every-allocation leak detector, all
//! reached through the `on_alloc`/`on_free` entry points the allocator crates
//! call on every allocation and deallocation.

#![cfg_attr(nightly_tls_active, feature(thread_local))]
#![deny(missing_docs)]

mod cast;
mod control;
mod hooks;
mod sampler;
#[cfg(test)]
mod tests;
mod tls;

pub use control::{
    disable_leak_detector, disable_profiling, enable_leak_detector, enable_profiling, is_active,
    is_leak_detector_enabled, is_profiling_enabled, register_alloc_hook, register_free_hook,
};
pub use hooks::{has_free_work, on_alloc, on_free};
pub use sampler::{Sample, StackId, dump_leaks, dump_profile};

/// Resets the profiler state, trace hooks, and sampled data. Intended for testing.
///
/// In-flight sample operations cannot publish or retire IDs across reset.
/// Callbacks already running are not joined. A concurrent enable after the
/// flags are cleared takes effect for sampling once both tables are reset.
///
/// Mnemosyne 0.16.0 removes this path from the default build; the same reset
/// stays available as `test_hooks::reset_profiler_for_testing` with the
/// `test-hooks` feature.
#[deprecated(
    since = "0.4.4",
    note = "test hook: enable the `test-hooks` feature and call `mnemosyne_prof::test_hooks::reset_profiler_for_testing`; Mnemosyne 0.16.0 removes this path from the default build"
)]
#[inline]
pub fn reset_profiler_for_testing() {
    control::reset_profiler_state();
}

/// Hooks for tests and benchmarks that drive the profiler's global state.
///
/// Present only with the `test-hooks` feature, so a default build carries no
/// reset that can clear another component's profiling or trace hooks.
#[cfg(feature = "test-hooks")]
pub mod test_hooks {
    /// Resets the profiler state, trace hooks, and sampled data.
    ///
    /// In-flight sample operations cannot publish or retire IDs across reset.
    /// Callbacks already running are not joined. A concurrent enable after the
    /// flags are cleared takes effect for sampling once both tables are reset.
    #[inline]
    pub fn reset_profiler_for_testing() {
        crate::control::reset_profiler_state();
    }
}
