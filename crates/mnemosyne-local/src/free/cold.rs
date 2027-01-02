//! The cold free path taken when a page or segment changes state.

use crate::LocalAllocatorSelector;
use crate::per_cpu;
use core::ptr::NonNull;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::types::{Block, Page, Segment};

/// # Safety
///
/// `block` must be a live, aligned, exclusively owned small block with
/// whole-block provenance (ADR 0012); `segment`, `page`, and `page_index` must
/// be the live metadata from `locate_segment(block)` with `page_index > 0`.
#[cold]
#[inline(never)]
pub(super) unsafe fn thread_free_cold<B: HasSegmentPool + LocalAllocatorSelector<B>>(
    block: *mut Block,
    page: *mut Page,
    segment: *mut Segment,
    page_index: usize,
) {
    // SAFETY: `segment` is the live header the caller located for `block`; the
    // encryption flag is an initialization-time field.
    let encrypted = unsafe { Segment::free_list_encrypted(segment) };
    if B::ENABLE_CPU_CACHE
        && per_cpu::try_free_cpu_in(
            B::cpu_cache(),
            block.cast::<u8>(),
            unsafe { (*page).size_class }.index(),
            encrypted,
        )
    {
        #[cfg(feature = "dealloc-probe")]
        crate::dealloc_counters::record(crate::dealloc_counters::DeallocPath::ColdOrRecursing);
        return;
    }

    // SAFETY: `block` came from this allocator under the same backend;
    // non-nullness is the allocator invariant. The page-local atomic free list
    // takes ownership of the pointer, and `segment`/`page_index` are the pair
    // the caller located for it. When `thread_free` transitions from empty to
    // non-empty, `mark_remote_free_page` sets `page_index`'s wake bit on the
    // live parent `segment` header; subsequent pushes while non-empty skip the
    // segment-header atomic entirely.
    unsafe {
        let was_empty = (*page).thread_free.push_located_returning_was_empty(
            NonNull::new_unchecked(block),
            segment,
            page_index,
            encrypted,
        );
        if was_empty {
            let _ = Segment::mark_remote_free_page(segment, page_index);
        }
    }
    #[cfg(feature = "dealloc-probe")]
    crate::dealloc_counters::record(crate::dealloc_counters::DeallocPath::ColdOrRecursing);
}
