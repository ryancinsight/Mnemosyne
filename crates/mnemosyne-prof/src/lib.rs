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
    reset_profiler_for_testing,
};
pub use hooks::{has_free_work, on_alloc, on_free};
pub use sampler::{Sample, StackId, dump_leaks, dump_profile};
