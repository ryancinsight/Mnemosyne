//! Aligned segment allocations from the OS or global pools.

#[cfg(test)]
mod acquire_tests;
mod alignment;
pub mod alloc;
pub mod pool;
pub mod stats;
#[cfg(test)]
pub mod tests;
#[cfg(test)]
mod tests_huge_pool;
#[cfg(test)]
mod tests_telemetry;

#[expect(
    deprecated,
    reason = "keeps the deprecated path until Mnemosyne 0.19.0 removes it"
)]
pub use alignment::checked_align_up;
pub use alloc::{
    AcquiredSegment, MAX_RETAINED_SEGMENTS, SEGMENT_MAPPING_SIZE, acquire_segment,
    allocate_segment, deallocate_segment, deallocate_segment_counted, decay_two_tier_segment_pool,
    purge_segment_pool, purge_segment_pool_counted, purge_segment_pool_with_warm,
    purge_segment_pool_with_warm_counted, release_segment_mapping, reset_empty_pages_in_segment,
    reset_page_run_in_segment, reset_segment_pool, try_deallocate_segment,
};
pub use pool::{
    GlobalHugePool, GlobalSegmentPool, HasSegmentPool, HugePoolStats, SegmentPoolStats,
    fork_child_release_all_pools, fork_prepare_all_pools, fork_release_all_pools,
};
pub use stats::{ArenaMemoryStats, SegmentRelease, arena_memory_stats};
