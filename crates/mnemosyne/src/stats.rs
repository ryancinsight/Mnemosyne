//! Allocator statistics: the snapshot type, live queries, retained-pool
//! maintenance, and the reporting surface.

mod maintenance;
mod query;
mod reporting;
mod types;

pub use maintenance::{
    decay, has_initialized_local_allocator, purge, purge_generic, purge_lazy, purge_standard,
    quiescent_maintenance, refresh_thread_locality, reset, reset_generic,
};
pub use query::{memory_stats, memory_stats_generic, memory_stats_json, memory_stats_json_generic};
pub use reporting::{BinStatsWindow, policy_summary, top_n_classes};
pub use types::MemoryStats;
