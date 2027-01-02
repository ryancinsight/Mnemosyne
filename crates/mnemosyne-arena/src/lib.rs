//! Shared arena and segment management logic for Mnemosyne.

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![deny(missing_docs)]

#[cfg(any(feature = "std", test))]
extern crate std;

extern crate alloc;

pub mod arena;
pub mod huge_os_arena;
mod mapping;
pub mod numa;
pub mod reservation_arena;
#[cfg(test)]
mod reservation_arena_tests;
pub mod scratch;
pub mod segment;

pub use arena::{
    HugeAllocation, allocate_large_or_huge, allocate_large_or_huge_on_node,
    allocate_large_or_huge_request, allocate_large_or_huge_with_freshness,
    deallocate_large_or_huge,
};
pub use huge_os_arena::{HUGE_PAGE_1G_BYTES, HugeOsPageArena};
pub use numa::{bind_segment_to_numa_node, current_numa_node};
pub use reservation_arena::{DEFAULT_RESERVATION_SLOTS, MAX_RESERVATION_SLOTS, ReservationArena};
pub use scratch::{
    AlignedAllocError, AlignedBuf, AlignedVec, DEFAULT_SCRATCH_ALIGN, Drain, IntoIter, ScratchBank,
    ScratchElement, ScratchPool,
};
pub use segment::{
    AcquiredSegment, ArenaMemoryStats, GlobalHugePool, GlobalSegmentPool, HasSegmentPool,
    HugePoolStats, MAX_RETAINED_SEGMENTS, SEGMENT_MAPPING_SIZE, SegmentPoolStats, acquire_segment,
    allocate_segment, arena_memory_stats, deallocate_segment, deallocate_segment_counted,
    decay_two_tier_segment_pool, fork_child_release_all_pools, fork_prepare_all_pools,
    fork_release_all_pools, purge_segment_pool, purge_segment_pool_counted,
    purge_segment_pool_with_warm, purge_segment_pool_with_warm_counted, release_segment_mapping,
    reset_empty_pages_in_segment, reset_page_run_in_segment, reset_segment_pool,
    try_deallocate_segment,
};
// The item is deprecated, so every path to it warns its callers; re-exporting
// it is what keeps the old path alive until Mnemosyne 0.19.0.
#[expect(
    deprecated,
    reason = "keeps the deprecated path until Mnemosyne 0.19.0 removes it"
)]
pub use segment::checked_align_up;

/// Constructs an [`AlignedVec`] from a literal list of elements.
///
/// Syntax mirrors `vec!` from the standard library:
/// - `aligned_vec![1u32, 2, 3]` — create from elements
/// - `aligned_vec![0u8; 64]` — fill with `n` copies of a value
///
/// # Examples
///
/// ```rust
/// use mnemosyne_arena::aligned_vec;
/// let v = aligned_vec![1u32, 2, 3];
/// assert_eq!(v.as_slice(), &[1, 2, 3]);
///
/// let zeros = aligned_vec![0u8; 8];
/// assert_eq!(zeros.len(), 8);
/// assert!(zeros.iter().all(|&b| b == 0));
/// ```
#[macro_export]
macro_rules! aligned_vec {
    () => {
        $crate::AlignedVec::dangling()
    };
    ($elem:expr; $n:expr) => {
        $crate::AlignedVec::filled($n, $elem)
    };
    ($($x:expr),+ $(,)?) => {{
        let slice: &[_] = &[$($x),+];
        $crate::AlignedVec::from_slice(slice)
    }};
}
