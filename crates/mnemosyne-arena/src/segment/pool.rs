//! Global segment caches: per-NUMA-node pools of retained segments and huge
//! mappings, with cross-node stealing when the local node is empty.

mod backend;
mod cache_aligned;
pub mod huge_pool;
pub mod list;
mod node_huge_bucket;
mod numa_bucket;
pub mod segment_pool;
mod tagged_stack;

#[doc(hidden)]
pub use backend::private;
pub use backend::{
    BackendPools, HasSegmentPool, HugePoolStats, SegmentPoolStats, fork_child_release_all_pools,
    fork_prepare_all_pools, fork_release_all_pools,
};
pub use huge_pool::GlobalHugePool;
pub use list::NodeSegmentPool;
pub use segment_pool::GlobalSegmentPool;
