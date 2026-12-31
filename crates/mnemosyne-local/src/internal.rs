//! Items the sibling crates call through, kept out of the crate's
//! documented entry-point list.

pub use crate::ThreadAllocator;
pub use crate::alloc::small_path_class;
pub use crate::options::ensure_options_initialized;
// Not an entry point: `mark_options_initialized` is the seam the
// `mnemosyne` crate uses to freeze options it configured itself. It lives
// here so the crate root lists what a consumer actually calls.
pub use crate::free::{do_local_free_internal, do_local_free_internal_policy};
pub use crate::free_helpers::{
    commit_in_place_free, free_large_or_huge_raw, free_large_or_huge_raw_with_donor,
};
pub use crate::options::mark_options_initialized;
pub use crate::realloc::small_realloc_fits_existing_class;
pub use crate::thread_free_layout;
pub use crate::usable_size::huge_allocation_size_with_donor;
pub use crate::validation::{initialize_allocated_bytes, poison_freed_bytes};

/// Resets the options flag and every tuning value to its default, and the
/// profiler with them. Exists only for tests.
///
/// Mnemosyne 0.16.0 removes this path from the default build; the same reset
/// stays available as `mnemosyne_local::test_hooks::reset_options_for_testing`
/// with the `test-hooks` feature.
#[deprecated(
    since = "0.10.3",
    note = "test hook: enable the `test-hooks` feature and call `mnemosyne_local::test_hooks::reset_options_for_testing`; Mnemosyne 0.16.0 removes this path from the default build"
)]
#[inline]
pub fn reset_options_for_testing() {
    crate::options::reset_options_state();
}
pub use core::alloc::Layout;
pub use core::ptr::NonNull;
pub use mnemosyne_arena::HasSegmentPool;
pub use mnemosyne_arena::{
    allocate_large_or_huge, allocate_large_or_huge_with_freshness, deallocate_large_or_huge,
};
pub use mnemosyne_core::constants::{
    MAX_SMALL_ALLOC_SIZE, MIN_BLOCK_SIZE, PAGE_SHIFT, PAGES_PER_SEGMENT, SEGMENT_SIZE,
};
pub use mnemosyne_core::size_class::size_to_class_nonzero;
pub use mnemosyne_core::types::{Block, Page, Segment};
pub use mnemosyne_core::validation::is_valid_layout_alloc_request;
