//! Deprecated crate-root forwarders for the `internal` seam.
//!
//! These names were re-exported at the crate root as well as under
//! [`crate::internal`]. The root copies are deprecated since 0.10.3 and
//! removed in Mnemosyne 0.19.0; each forwards, inlined, to the one
//! implementation the `internal` paths name.

use crate::ThreadAllocator;
use core::alloc::Layout;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::policy::AllocPolicy;
use mnemosyne_core::types::{Block, Page, Segment};

/// Internal implementation of local deallocation.
///
/// # Safety
///
/// Same contract as [`crate::internal::do_local_free_internal`].
#[deprecated(
    since = "0.10.3",
    note = "use `mnemosyne_local::internal::do_local_free_internal`; the crate-root copy is removed in Mnemosyne 0.19.0"
)]
#[inline(always)]
pub unsafe fn do_local_free_internal<B: HasSegmentPool>(
    alloc: &mut ThreadAllocator<B>,
    block: *mut Block,
    page: *mut Page,
    segment: *mut Segment,
    page_index: usize,
) -> bool {
    // SAFETY: forwards this function's own contract unchanged.
    unsafe { crate::free::do_local_free_internal::<B>(alloc, block, page, segment, page_index) }
}

/// Policy-aware inner free.
///
/// # Safety
///
/// Same contract as [`crate::internal::do_local_free_internal_policy`].
#[deprecated(
    since = "0.10.3",
    note = "use `mnemosyne_local::internal::do_local_free_internal_policy`; the crate-root copy is removed in Mnemosyne 0.19.0"
)]
#[inline(always)]
pub unsafe fn do_local_free_internal_policy<P: AllocPolicy, B: HasSegmentPool>(
    alloc: &mut ThreadAllocator<B>,
    block: *mut Block,
    page: *mut Page,
    segment: *mut Segment,
    page_index: usize,
) -> bool {
    // SAFETY: forwards this function's own contract unchanged.
    unsafe {
        crate::free::do_local_free_internal_policy::<P, B>(alloc, block, page, segment, page_index)
    }
}

/// Frees a large/huge block by recovering its owning segment via the registry.
///
/// # Safety
///
/// Same contract as [`crate::internal::free_large_or_huge_raw`].
#[deprecated(
    since = "0.10.3",
    note = "use `mnemosyne_local::internal::free_large_or_huge_raw`; the crate-root copy is removed in Mnemosyne 0.19.0"
)]
#[inline(always)]
pub unsafe fn free_large_or_huge_raw<B: HasSegmentPool>(
    ptr: *mut u8,
    enable_poisoning: bool,
    poison_free_byte: u8,
) {
    // SAFETY: forwards this function's own contract unchanged.
    unsafe {
        crate::free_helpers::free_large_or_huge_raw::<B>(ptr, enable_poisoning, poison_free_byte);
    }
}

/// Whether a small reallocation can stay in its current size class.
#[deprecated(
    since = "0.10.3",
    note = "use `mnemosyne_local::internal::small_realloc_fits_existing_class`; the crate-root copy is removed in Mnemosyne 0.19.0"
)]
#[inline(always)]
pub fn small_realloc_fits_existing_class(layout: Layout, new_size: usize) -> bool {
    crate::realloc::small_realloc_fits_existing_class(layout, new_size)
}

/// Applies allocation-time initialization required by `P`.
///
/// # Safety
///
/// Same contract as [`crate::internal::initialize_allocated_bytes`].
#[deprecated(
    since = "0.10.3",
    note = "use `mnemosyne_local::internal::initialize_allocated_bytes`; the crate-root copy is removed in Mnemosyne 0.19.0"
)]
#[inline(always)]
pub unsafe fn initialize_allocated_bytes<P: AllocPolicy>(ptr: *mut u8, size: usize) {
    // SAFETY: forwards this function's own contract unchanged.
    unsafe { crate::validation::initialize_allocated_bytes::<P>(ptr, size) }
}

/// Applies free-time poisoning required by `P`.
///
/// # Safety
///
/// Same contract as [`crate::internal::poison_freed_bytes`].
#[deprecated(
    since = "0.10.3",
    note = "use `mnemosyne_local::internal::poison_freed_bytes`; the crate-root copy is removed in Mnemosyne 0.19.0"
)]
#[inline(always)]
pub unsafe fn poison_freed_bytes<P: AllocPolicy>(ptr: *mut u8, size: usize) {
    // SAFETY: forwards this function's own contract unchanged.
    unsafe { crate::validation::poison_freed_bytes::<P>(ptr, size) }
}
