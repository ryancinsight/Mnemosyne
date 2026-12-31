//! Address-arithmetic helpers: recovering a `(Segment, page_index)` pair or
//! a page-metadata pointer from a user allocation pointer.
//!
//! These four free functions are the **single authoritative**
//! pointer→(segment, page\_index) and pointer→page classifiers shared by the
//! free, realloc, and usable-size fast paths.

use super::{Segment, registry};
use crate::constants::{PAGE_SHIFT, PAGES_PER_SEGMENT, SEGMENT_SIZE};
use crate::types::Page;

/// Recovers the parent segment header and page index for a user pointer.
///
/// Every small allocation lives inside a `SEGMENT_ALIGN`-aligned segment, so
/// masking the address down to `SEGMENT_SIZE` yields the segment header, and
/// the mid-address `PAGE_SHIFT` bits (masked by `PAGES_PER_SEGMENT - 1`) yield
/// the page index. This is the single authoritative pointer→(segment,
/// page_index) classifier shared by the free, realloc, and usable-size paths.
///
/// Only the address of `ptr` is used. The header pointer takes its provenance
/// from the [`registry`](super::registry) entry of the mapping that holds the
/// chunk, never from `ptr`: a caller's pointer may carry provenance covering
/// only its own bytes (ADR 0012), and ADR 0009 rules out exposed provenance.
///
/// # Safety
///
/// `ptr` must be a non-null pointer returned by a Mnemosyne small/huge
/// allocation, so `page_index` is a valid index into `pages` (note: when
/// `page_index == 0`, a `SEGMENT_ALIGN`-aligned huge payload sits at the
/// boundary and callers must check `page_index == 0` before dereferencing).
/// An address no registered mapping covers aborts as corruption.
#[inline(always)]
pub unsafe fn locate_segment(ptr: *mut u8) -> (*mut Segment, usize) {
    let addr = ptr.addr();
    let segment = mapping_pointer(addr, addr & !(SEGMENT_SIZE - 1)).cast::<Segment>();
    let page_index = (addr >> PAGE_SHIFT) & (PAGES_PER_SEGMENT - 1);
    (segment, page_index)
}

/// Reads the huge-allocation back-pointer stored one slot before `ptr`.
///
/// The slot lies outside the caller's bytes, so it is read through the
/// registered mapping's provenance rather than `ptr.sub(1)`.
///
/// # Safety
///
/// `ptr` must be the start of a live large/huge allocation, whose aligned,
/// initialized metadata slot precedes it inside the same registered mapping.
/// An underflowing address or one no registered mapping covers aborts as
/// corruption.
#[inline]
#[must_use]
pub unsafe fn huge_back_pointer(ptr: *mut u8) -> *mut Segment {
    let addr = ptr.addr();
    // SAFETY: `ptr` is a live Mnemosyne allocation whose hand-off orders this
    // lookup after its mapping's registration.
    let donor = unsafe { registry::mapping_donor_registered(addr) };
    if donor.is_null() {
        crate::abort::abort_on_corruption("pointer is not inside a registered Mnemosyne mapping");
    }
    // SAFETY: forwarded from caller; `donor` carries the registered mapping's
    // full provenance for `ptr`.
    unsafe { huge_back_pointer_with_donor(donor, ptr) }
}

/// Reads the huge-allocation back-pointer using an already-resolved mapping
/// `donor` (e.g. `segment.cast()` from [`locate_segment`]), avoiding a second
/// registry lookup.
///
/// # Safety
///
/// `donor` must carry full mapping provenance covering the metadata slot
/// immediately before `ptr`, and `ptr` must satisfy [`huge_back_pointer`].
#[inline]
#[must_use]
pub unsafe fn huge_back_pointer_with_donor(donor: *mut u8, ptr: *mut u8) -> *mut Segment {
    let Some(slot_addr) = ptr.addr().checked_sub(size_of::<*mut Segment>()) else {
        crate::abort::abort_on_corruption(
            "huge allocation pointer underflows back-pointer metadata slot",
        );
    };
    let slot = donor.with_addr(slot_addr).cast::<*mut Segment>();
    // SAFETY: the slot is aligned (huge allocations align `user_addr` to at
    // least `ALLOC_PAGE_BYTES`), initialized before `ptr` is published, live
    // per the caller's contract, and `slot` carries `donor`'s mapping provenance.
    unsafe { slot.read() }
}

/// A pointer to `target` carrying the provenance of the mapping that the
/// registry records for the chunk containing `key`.
#[inline(always)]
fn mapping_pointer(key: usize, target: usize) -> *mut u8 {
    // SAFETY: called only from `locate_segment` on a live Mnemosyne allocation
    // whose hand-off orders this lookup after its mapping's registration.
    let donor = unsafe { registry::mapping_donor_registered(key) };
    if donor.is_null() {
        crate::abort::abort_on_corruption("pointer is not inside a registered Mnemosyne mapping");
    }
    donor.with_addr(target)
}

/// Recovers a page-metadata pointer without borrowing the enclosing mapping.
///
/// Mnemosyne stores allocator metadata and user blocks in one OS mapping.
/// Cached intrusive-list pointers therefore cross user alloc/free calls that
/// may invalidate reference-derived provenance. Metadata access must re-create
/// provenance from the live mapping address instead of retaining a tag from an
/// earlier `&mut Segment::pages` projection.
///
/// # Safety
///
/// `segment` must identify a live initialized segment and `page_index` must be
/// less than `PAGES_PER_SEGMENT`.
#[inline(always)]
pub unsafe fn locate_page(segment: *mut Segment, page_index: usize) -> *mut Page {
    debug_assert!(page_index < PAGES_PER_SEGMENT);
    // SAFETY: the caller guarantees a live segment and an in-range index. Keep
    // the page recovery on the canonical segment-derived path so every access
    // through the segment metadata shares one provenance and no stale borrow can
    // survive across the alloc/free or reclaim hops.
    unsafe { Page::page_in_segment(segment, page_index) }
}
