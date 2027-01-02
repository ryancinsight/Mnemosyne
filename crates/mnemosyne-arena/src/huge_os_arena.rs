//! Pre-reserved explicit huge OS page arenas (1 GiB / 2 MiB `MAP_HUGETLB` or
//! `MEM_LARGE_PAGES`) whose carved segments are pinned, non-purgeable, and
//! non-guardable for the arena's lifetime.

use crate::numa::current_numa_node;
use crate::segment::HasSegmentPool;
use core::marker::PhantomData;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};
use mnemosyne_core::constants::{SEGMENT_ALIGN, SEGMENT_SIZE};
use mnemosyne_core::quantity::{Byte, Information, IntegerUnitError};
use mnemosyne_core::types::Segment;

/// Size of a single 1 GiB huge OS page (`1 << 30` bytes).
pub const HUGE_PAGE_1G_BYTES: usize = 1 << 30;

/// Pre-reserved arena backed by explicit huge OS pages.
///
/// Segments carved via [`Self::carve_segment`] are marked with
/// `pinned_huge_os_page = true`, opting them out of purging, per-page resets,
/// and guard-page installation. Carved segments remain backed by this arena's
/// mapping and must **not** be passed individually to
/// [`crate::release_segment_mapping`]; dropping the arena releases the entire
/// reservation once.
pub struct HugeOsPageArena<B: HasSegmentPool> {
    base: NonNull<u8>,
    capacity_bytes: usize,
    next_offset: AtomicUsize,
    _backend: PhantomData<B>,
}

// SAFETY: `base` points to an exclusive OS mapping owned by this arena until
// `Drop`, and `next_offset` is synchronized atomically.
unsafe impl<B: HasSegmentPool> Send for HugeOsPageArena<B> {}
// SAFETY: concurrent `carve_segment` calls synchronize through `next_offset`
// and hand out disjoint `SEGMENT_SIZE` slices of the mapping.
unsafe impl<B: HasSegmentPool> Sync for HugeOsPageArena<B> {}

impl<B: HasSegmentPool> HugeOsPageArena<B> {
    /// Attempts to pre-reserve `pages_1gib` worth of 1 GiB huge OS pages.
    ///
    /// Returns `None` gracefully when `pages_1gib == 0`, size overflows,
    /// `B::SUPPORTS_LARGE_OS_PAGES` is `false`, or kernel privileges/pools are
    /// unavailable.
    #[must_use]
    pub fn try_reserve(pages_1gib: usize) -> Option<Self> {
        let bytes = pages_1gib.checked_mul(HUGE_PAGE_1G_BYTES)?;
        Self::try_reserve_bytes(bytes, true)
    }

    /// Attempts to pre-reserve `bytes` (must be a non-zero multiple of
    /// `SEGMENT_SIZE`) backed by explicit huge OS pages.
    ///
    /// Returns `None` gracefully when unavailable or unaligned.
    #[must_use]
    pub fn try_reserve_bytes(bytes: usize, prefer_1gib: bool) -> Option<Self> {
        if bytes == 0 || !bytes.is_multiple_of(SEGMENT_SIZE) || !B::SUPPORTS_LARGE_OS_PAGES {
            return None;
        }
        // SAFETY: `bytes` is non-zero and `SEGMENT_SIZE`-aligned.
        let raw = unsafe { crate::mapping::map_huge_os_pages::<B>(bytes, prefer_1gib) };
        let base = NonNull::new(raw)?;
        if !base.as_ptr().addr().is_multiple_of(SEGMENT_ALIGN) {
            // SAFETY: unaligned mapping is immediately rolled back before any
            // segment is carved from it.
            let _released = unsafe { crate::mapping::unmap::<B>(base.as_ptr(), bytes) };
            return None;
        }
        Some(Self {
            base,
            capacity_bytes: bytes,
            next_offset: AtomicUsize::new(0),
            _backend: PhantomData,
        })
    }

    /// Always returns `true`: segments carved from this arena are backed by
    /// pinned huge OS pages.
    #[must_use]
    #[inline]
    pub const fn is_pinned_huge_os_page(&self) -> bool {
        true
    }

    /// Always returns `false`: pinned huge OS page arenas opt out of purging
    /// and page-level resets.
    #[must_use]
    #[inline]
    pub const fn allows_purge(&self) -> bool {
        false
    }

    /// Always returns `false`: guard pages cannot be installed inside pinned
    /// huge OS page mappings without splitting or faulting the huge page.
    #[must_use]
    #[inline]
    pub const fn allows_guard_pages(&self) -> bool {
        false
    }

    /// Total reserved capacity in bytes.
    #[must_use]
    #[inline]
    pub const fn capacity_bytes(&self) -> usize {
        self.capacity_bytes
    }

    /// Total reserved capacity as an exact [`Information<usize>`].
    ///
    /// # Errors
    ///
    /// Returns [`IntegerUnitError::Overflow`] if `capacity_bytes * 8` overflows `usize`.
    #[inline]
    pub fn capacity_info(&self) -> Result<Information<usize>, IntegerUnitError> {
        Information::<usize>::try_from_unit::<Byte>(self.capacity_bytes)
    }

    /// Number of uncarved `SEGMENT_SIZE` slots currently remaining.
    #[must_use]
    #[inline]
    pub fn remaining_segments(&self) -> usize {
        let used = self
            .next_offset
            .load(Ordering::Acquire)
            .min(self.capacity_bytes);
        (self.capacity_bytes - used) / SEGMENT_SIZE
    }

    /// Carves the next disjoint `SEGMENT_SIZE`-aligned [`Segment`] from this
    /// arena and marks it pinned (`pinned_huge_os_page = true`).
    ///
    /// Returns `None` once the reservation is exhausted.
    ///
    /// # Lifetime & Ownership Contract
    ///
    /// All carved segment pointers borrow backing memory owned by this arena:
    /// they must not be accessed after `self` is dropped. Carved segments share
    /// a single OS reservation and must never be passed to
    /// [`deallocate_segment`](crate::deallocate_segment),
    /// [`try_deallocate_segment`](crate::try_deallocate_segment), or a
    /// thread-local pool that may release individual segment mappings.
    #[must_use]
    pub fn carve_segment(&self) -> Option<*mut Segment> {
        let mut current = self.next_offset.load(Ordering::Relaxed);
        let offset = loop {
            let next = current.checked_add(SEGMENT_SIZE)?;
            if next > self.capacity_bytes {
                return None;
            }
            match self.next_offset.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break current,
                Err(actual) => current = actual,
            }
        };

        // SAFETY: `offset + SEGMENT_SIZE <= self.capacity_bytes` and `self.base`
        // is `SEGMENT_ALIGN`-aligned, so `seg_bytes` is a disjoint, aligned,
        // writable segment slot within this arena's reservation.
        let seg_bytes = unsafe { self.base.as_ptr().add(offset) };
        let seg = seg_bytes.cast::<Segment>();
        let numa_node = current_numa_node();
        // SAFETY: `seg` is freshly carved and exclusively owned here.
        unsafe {
            Segment::initialize(seg, seg_bytes, numa_node);
            Segment::set_pinned_huge_os_page(seg, true);
            if B::FRESH_MAPPINGS_ZEROED {
                (*seg).page_zeroed_mask = !1_u32;
            }
        }
        Some(seg)
    }
}

impl<B: HasSegmentPool> Drop for HugeOsPageArena<B> {
    fn drop(&mut self) {
        // SAFETY: `self.base` and `self.capacity_bytes` match the exact
        // `map_huge_os_pages` reservation owned exclusively by this arena. If
        // the backend refuses release, no further recovery exists in `Drop`.
        let _released =
            unsafe { crate::mapping::unmap::<B>(self.base.as_ptr(), self.capacity_bytes) };
    }
}

#[cfg(test)]
#[path = "huge_os_arena_tests.rs"]
mod tests;
