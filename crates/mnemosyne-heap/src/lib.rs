//! Heap handles and tiered placement backends for Mnemosyne.
//!
//! Two concerns live here. [`Heap`] is the owning allocator handle, and
//! [`TieredHeap`] extends it with placement across memory tiers
//! ([`MemoryTier`], [`PlacementHint`]) so a caller can steer an allocation
//! toward the tier that matches its access pattern rather than treating
//! all memory as uniform. [`numa`] executes the node-level half of that
//! vocabulary — `mbind` binding, interleave allocation, and first-touch —
//! so a [`PlacementHint::Numa`] is honored by the allocator, not just
//! resolved to a tier.
//!
//! The `brand` family ([`BrandedBox`], [`BrandedVec`], [`BrandedBlock`],
//! [`BrandedCell`])
//! carries an invariant lifetime that ties an allocation to the [`scope`]
//! it came from. Because the brand is invariant, a block cannot be
//! returned to a heap other than the one that produced it: the mismatch is
//! a type error rather than a runtime check, which is what keeps the
//! `no_std` free path free of validation.

#![no_std]
#![deny(missing_docs)]

extern crate alloc as std_alloc;

/// Invariant-lifetime brands binding an allocation to its originating
/// scope, so cross-heap returns are a compile error.
pub mod brand;
/// Single-value owning handle for a branded allocation.
pub mod branded_box;
/// Growable branded sequence.
pub mod branded_vec;
/// The owning allocator handle and its reallocation contract.
pub mod heap;
/// NUMA-node binding, interleave allocation, and first-touch execution.
pub mod numa;
pub(crate) mod raw_heap;
/// Multiplexed M:N worker shard pool over `RawHeap`.
pub mod shard_pool;
pub mod staging;
pub mod tier;
pub mod tiered_backend;
pub(crate) mod tiered_block;
pub mod tiered_heap;
mod tiered_numa;
/// Fence-gated cross-thread transfer leases and bounded retirement quarantine.
pub mod transfer;

#[cfg(test)]
mod tests;

pub use brand::{
    BrandedBlock, BrandedCell, InvariantLifetime, SyncRegionToken, ThreadLocalToken, scope,
    scope_bulk, sync_scope,
};
pub use branded_box::BrandedBox;
pub use branded_vec::BrandedVec;
pub use heap::{Heap, ReallocError, ReallocFailure};
pub use numa::{NumaBuffer, NumaError, allocate_interleaved, bind_to_node, first_touch};
pub use shard_pool::{ShardLease, ShardPoolStats, WorkerShardPool};
pub use staging::{CachedDomainReservation, NumaStagingPolicy, UnifiedDomainReservation};
pub use tier::{MemoryTier, PlacementHint};
pub use tiered_backend::TieredBackend;
pub use tiered_block::{TieredBlock, TieredReallocError};
pub use tiered_heap::{TieredHeap, scope_tiered};
pub use transfer::{FenceEpoch, FenceQuarantine, FenceState, TransferLease};
