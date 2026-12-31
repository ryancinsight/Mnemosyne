//! Segment ownership, reclamation, and defragmentation for the thread allocator.

mod deferred_chain;
mod ownership;
mod reclaim;

pub use reclaim::QuiescentMaintenanceReport;
