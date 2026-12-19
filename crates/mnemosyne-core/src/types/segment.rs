//! Segment metadata: the fixed-size mapping that owns a run of pages.
//!
//! Responsibility is split across focused submodules (private implementation
//! submodules re-exported here, plus the public `registry` namespace):
//! - `location` — `locate_segment` / `huge_back_pointer` /
//!   `huge_back_pointer_with_donor` / `locate_page` helpers.
//! - `freelist` — cookie derivation, mode validation, encryption-flag read.
//! - `access` — ownership and current-slicing raw-pointer accessors.
//! - `ownership` — the `SegmentOwnership` atomic pair type.
//! - `header` — the `Segment` struct shape, its `Send`/`Sync` impls,
//!   `Default`, and the `initialize` / `huge_mapping_suffix_from` lifecycle
//!   methods.
//! - `registry` — two-level chunk registry supplying mapping provenance for
//!   free-path metadata lookups (ADR 0012).

mod access;
mod freelist;
mod header;
mod location;
mod ownership;
pub mod registry;

pub use access::OccupiedPageBits;
pub use header::Segment;
pub use location::{huge_back_pointer, huge_back_pointer_with_donor, locate_page, locate_segment};
pub use ownership::SegmentOwnership;
