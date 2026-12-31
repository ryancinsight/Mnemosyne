//! Page metadata: a size-classed run of blocks inside a segment, with its
//! local and cross-thread free lists.

mod header;
mod init;
mod occupancy;
mod reclaim;

pub use header::Page;
pub(super) use header::assert_block_in_page;
pub use init::{try_pop_bump_block, try_pop_bump_block_when_lists_empty};
