//! The Mnemosyne high-performance memory allocator global interface.

#![no_std]
#![deny(missing_docs)]

extern crate alloc;
// `counting` keeps its per-thread counters in `std::thread_local!`.
// `mnemosyne-local`, a required dependency, already links `std`, so this adds
// no requirement.
extern crate std;

mod allocator;
pub mod counting;
mod options;
mod region;
pub mod scratch;
mod shared;
mod stats;

pub use allocator::{Mnemosyne, MnemosyneAllocator, warm_current_thread};
#[doc(hidden)]
pub use mnemosyne_arena::scratch_literal;
/// Build a Mnemosyne-owned aligned vector from a literal.
#[macro_export]
macro_rules! aligned_vec {
 ($($tokens:tt)*) => {$crate::scratch_literal!($crate::AlignedVec<_>; $($tokens)*)};
}
pub use mnemosyne_backend::MemoryBackendWrapper;
#[cfg(feature = "cuda")]
pub use mnemosyne_backend::{
    CudaDeviceBackend, CudaGddrBackend, CudaHbmBackend, CudaHostPinnedBackend, CudaUnifiedBackend,
    is_cuda_available,
};
#[cfg(not(feature = "cuda"))]
mod deprecated_cuda;
#[cfg(not(feature = "cuda"))]
#[expect(
    deprecated,
    reason = "keeps the featureless CUDA paths until Mnemosyne 0.19.0 removes them"
)]
pub use deprecated_cuda::{
    CudaDeviceBackend, CudaGddrBackend, CudaHbmBackend, CudaHostPinnedBackend, CudaUnifiedBackend,
    is_cuda_available,
};
pub use mnemosyne_core::{
    AllocPolicy, HardenedPolicy, PolicyMarker, SecurePolicy, StandardPolicy,
    constants::NUM_SIZE_CLASSES,
    mitigations,
    options::MnemosyneOptions,
    size_class::{
        SizeClassInfo, all_class_info, block_index_in_page, class_to_max_blocks, class_to_size,
        round_up_size_saturating, size_class_fragmentation, size_to_class, size_to_class_nonzero,
    },
};

/// Right shift of the size-class division trick (`offset * div_mult >> SHIFT`).
///
/// A size-class table internal, not part of the facade's contract: Mnemosyne
/// 0.19.0 removes it from the facade. It stays at
/// `mnemosyne_core::size_class::LEMIRE_DIV_SHIFT` in `mnemosyne-memory-core`,
/// and [`SizeClassInfo::block_index`] applies it for callers that only need
/// the block index.
#[deprecated(
    since = "0.13.6",
    note = "size-class table internal: use `mnemosyne_core::size_class::LEMIRE_DIV_SHIFT` from `mnemosyne-memory-core` (or `SizeClassInfo::block_index`); Mnemosyne 0.19.0 removes it from the facade"
)]
pub const LEMIRE_DIV_SHIFT: u32 = mnemosyne_core::size_class::LEMIRE_DIV_SHIFT;
#[cfg(feature = "branded")]
pub use mnemosyne_heap::{
    BrandedBlock, BrandedBox, BrandedCell, BrandedVec, Heap, InvariantLifetime, ReallocError,
    ReallocFailure, SyncRegionToken, ThreadLocalToken, scope as branded_scope, sync_scope,
};
pub use mnemosyne_local::{
    BinSnapshot, LocalAllocatorSelector, SizeClassOccupancy, all_bin_snapshots, alloc_distribution,
    bin_snapshot, flush_tls_stats, hottest_class, reset_bin_stats, reset_generation_count,
    summary_line, total_alloc_count, total_internal_fragmentation, total_live_bytes,
    total_requested_bytes, usable_size,
};
pub use mnemosyne_prof::{
    disable_leak_detector, disable_profiling, dump_leaks, dump_profile, enable_leak_detector,
    enable_profiling, is_leak_detector_enabled, is_profiling_enabled, register_alloc_hook,
    register_free_hook,
};
pub use options::{configure, get_options};
pub use region::{ByteRegion, Region, RegionError, RegionSlice};
pub use scratch::{
    AlignedBuf, AlignedVec, DEFAULT_SCRATCH_ALIGN, Drain, IntoIter, MAX_POOL_SLOTS, ScratchBank,
    ScratchElement, ScratchPool,
};
pub use shared::Shared;
pub use stats::{
    BinStatsWindow, MemoryStats, decay, memory_stats, memory_stats_generic, memory_stats_json,
    memory_stats_json_generic, policy_summary, purge, purge_generic, purge_lazy, purge_standard,
    reset, reset_generic, top_n_classes,
};
