//! `Page` metadata layout, free-list selection, parent/start pointer recovery,
//! and the shared block-in-page corruption guard.

use crate::abort::abort_on_corruption;
use crate::constants::MIN_BLOCK_SIZE;
use crate::quantity::BlockBytes;
use crate::route::SizeClass;
use crate::sync::AtomicFreeList;
use crate::types::Block;
use crate::types::Segment;
use core::ptr::NonNull;

#[cfg(target_pointer_width = "64")]
const PARITY_MULTIPLIER: usize = 0x9E37_79B9_7F4A_7C15;

#[cfg(target_pointer_width = "32")]
// The 32-bit word is the low half of the 64-bit mixer constant. Keeping the
// same low-word mixing preserves deterministic parity without an overflowing
// literal on wasm32 and other 32-bit targets.
const PARITY_MULTIPLIER: usize = 0x7F4A_7C15;

/// Metadata representing a page of memory.
///
/// Each page manages blocks of a single size class. Outside Loom, `Page` is
/// `#[repr(C, align(64))]` with pointer/atomic fields packed first, keeping
/// the struct to exactly one 64-byte cache line and eliminating cross-page
/// false sharing in `Segment::pages`. The back-pointer to the parent segment
/// is omitted because every caller recovers it by rounding the page address
/// down to `SEGMENT_ALIGN`.
#[cfg_attr(not(mnemosyne_loom), repr(C, align(64)))]
pub struct Page {
    /// Thread-local free list of blocks.
    pub free: Option<NonNull<Block>>,
    /// Alternate free list used by the random-preserve sharding policy.
    ///
    /// This second list keeps the allocator's LIFO reuse pattern from always
    /// returning the same block order on high-contention pages. It is enabled
    /// when a page is initialized with `RANDOMIZE_ALLOCATION` or when a page
    /// hits an active dual-free-list policy. The page still preserves the
    /// single `block_size`/`alloc_count` layout: the second head is just a
    /// compact zero-overhead extension of the page metadata that is checked
    /// with a deterministic parity bit rather than a full `rand` dependency.
    pub secondary_free: Option<NonNull<Block>>,
    /// Lock-free list of blocks freed by other threads.
    pub thread_free: AtomicFreeList,
    /// Pointer to the next page in the thread-local size class list.
    pub next_page: Option<NonNull<Page>>,
    /// Pointer to the previous page in the thread-local size class list.
    pub prev_page: Option<NonNull<Page>>,
    /// Size of the blocks allocated in this page.
    ///
    /// A small-page stride. A huge mapping length is
    /// [`Segment::huge_mapping_bytes`](crate::types::Segment::huge_mapping_bytes),
    /// not this field.
    pub block_size: BlockBytes,
    /// Number of active allocations.
    pub alloc_count: u32,
    /// Number of blocks initialized so far (for lazy/bump-allocated fresh pages).
    pub initialized_blocks: u32,
    /// The size class of this page.
    pub size_class: SizeClass,
    /// Current list state of this page (0=None, 1=Active, 2=Full, 3=Empty).
    pub list_state: u8,
    /// Index of this page in its parent segment.
    pub page_index: u8,
}

#[cfg(not(mnemosyne_loom))]
const _: () = {
    use core::mem::{align_of, size_of};
    assert!(size_of::<Page>() == 64);
    assert!(align_of::<Page>() == 64);
};

// SAFETY: `Page` is a metadata header embedded in its parent `Segment`. Its
// `NonNull` fields (`free`, `next_page`, `prev_page`) and counters are mutated
// only by the page's proven owner under the segment-ownership protocol; the
// sole field touched by foreign threads is `thread_free`, an `AtomicFreeList`.
// No field is thread-affine, so moving a `Page` header between threads (`Send`)
// is sound once ownership has transferred with its parent segment.
unsafe impl Send for Page {}
// SAFETY: the only state mutated through a shared `&Page` across threads is the
// `thread_free` `AtomicFreeList` (which is itself `Sync`); every other field is
// mutated exclusively by the proven owner, so concurrent shared access observes
// no data race.
unsafe impl Sync for Page {}

impl Page {
    /// Creates a new uninitialized `Page`.
    ///
    /// Non-`const` under `cfg(mnemosyne_loom)` only: loom's instrumented
    /// atomics cannot be built in a const context. The shipped allocator keeps the const form.
    #[cfg_attr(not(mnemosyne_loom), doc = "")]
    #[cfg(not(mnemosyne_loom))]
    pub const fn new() -> Self {
        Self {
            free: None,
            secondary_free: None,
            thread_free: AtomicFreeList::new(),
            block_size: BlockBytes::ZERO,
            alloc_count: 0,
            initialized_blocks: 0,
            next_page: None,
            prev_page: None,
            size_class: SizeClass::ZERO,
            list_state: 0,
            page_index: 0,
        }
    }

    /// Loom-build constructor. See the `cfg(not(mnemosyne_loom))` form above.
    #[cfg(mnemosyne_loom)]
    pub fn new() -> Self {
        Self {
            free: None,
            secondary_free: None,
            thread_free: AtomicFreeList::new(),
            block_size: BlockBytes::ZERO,
            alloc_count: 0,
            initialized_blocks: 0,
            next_page: None,
            prev_page: None,
            size_class: SizeClass::ZERO,
            list_state: 0,
            page_index: 0,
        }
    }
}

impl Default for Page {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl Page {
    /// Returns this page's index within its parent segment's `pages` array.
    ///
    /// `Segment::initialize` assigns this field for every page. Keeping the
    /// index in metadata avoids repeated address-difference division on hot
    /// paths that need a segment key or physical page start.
    #[inline(always)]
    pub fn index_in_segment(&self) -> usize {
        usize::from(self.page_index)
    }

    /// Recovers the parent segment from a raw page pointer.
    ///
    /// The result retains the page pointer's allocation provenance while its
    /// address is aligned down to the segment boundary. Callers must therefore
    /// pass a page pointer projected from the complete segment mapping, not a
    /// pointer reconstructed from an integer address.
    ///
    /// # Safety
    ///
    /// `page` must identify a live page inside its segment mapping.
    #[inline(always)]
    pub unsafe fn parent_segment_of(page: *const Page) -> *mut Segment {
        let segment_addr = page.addr() & !(crate::constants::SEGMENT_SIZE - 1);
        page.map_addr(|_| segment_addr).cast_mut().cast()
    }

    /// Returns an access-capable pointer to a page's physical storage.
    ///
    /// This form derives from the parent segment pointer and therefore
    /// preserves provenance for the complete segment mapping.
    ///
    /// # Safety
    ///
    /// `segment` must identify a live segment allocation and `page_index` must
    /// be in `1..PAGES_PER_SEGMENT`.
    #[inline(always)]
    pub unsafe fn page_start_in_segment(segment: *mut Segment, page_index: usize) -> *mut u8 {
        debug_assert!(page_index > 0 && page_index < crate::constants::PAGES_PER_SEGMENT);
        // SAFETY: the caller guarantees a live full-segment mapping and an
        // in-range page index, so this offset stays inside that allocation.
        unsafe {
            segment
                .cast::<u8>()
                .add(page_index << crate::constants::PAGE_SHIFT)
        }
    }

    /// Returns the maximum number of blocks that can fit in this page.
    #[inline(always)]
    pub fn max_blocks(&self) -> usize {
        crate::size_class::class_to_max_blocks(self.size_class.index())
    }

    /// Returns the page-wake threshold for a given size class under a policy's
    /// hysteresis denominator.
    ///
    /// This centralizes the snmalloc-inspired hysteresis rule so every page-list
    /// transition uses the same SSOT for wake eligibility and the tuning knob is
    /// one compile-time constant instead of multiple ad hoc computations.
    #[inline(always)]
    pub fn wake_threshold_for_class(class: usize, denominator: usize) -> usize {
        let max_blocks = crate::size_class::class_to_max_blocks(class);
        max_blocks / denominator.max(1)
    }

    /// Returns `true` when the page has freed enough blocks to re-enter the
    /// active list under the policy's wake-delay hysteresis.
    #[inline(always)]
    pub fn should_reactivate_after_free(
        class: usize,
        alloc_count: usize,
        denominator: usize,
    ) -> bool {
        let max_blocks = crate::size_class::class_to_max_blocks(class);
        let freed_so_far = max_blocks.saturating_sub(alloc_count);
        let wake_threshold = Self::wake_threshold_for_class(class, denominator);
        freed_so_far >= wake_threshold
    }

    /// Returns `true` when the alternate free list should be preferred for this
    /// page, using a deterministic parity bit rather than a runtime RNG.
    ///
    /// This is the low-overhead core of the snmalloc-inspired "random preserve"
    /// policy: the allocator rotates between the primary and secondary lists
    /// without introducing a heap allocation or entropy dependency in the hot
    /// path.
    ///
    #[inline(always)]
    unsafe fn secondary_parity(page: *const Page, alloc_count: usize) -> bool {
        // SAFETY: caller guarantees `page` is live initialized page metadata.
        let block_size = unsafe { (*page).block_size }.as_usize();
        let seed = page.addr()
            ^ alloc_count.wrapping_mul(PARITY_MULTIPLIER)
            ^ block_size.wrapping_mul(0xD1B54A35);
        (seed & 1) != 0
    }

    /// # Safety
    ///
    /// `page` must identify a live, initialized page whose metadata is owned by
    /// the current allocator context. The function reads `secondary_free` and
    /// `block_size` directly from that page header.
    #[inline(always)]
    pub unsafe fn prefer_secondary_free(page: *mut Page, alloc_count: usize) -> bool {
        // SAFETY: `page` is live initialized page metadata per this function's
        // contract, and the reads below touch only its own header fields.
        if unsafe { (*page).secondary_free }.is_none() {
            return false;
        }
        // SAFETY: forwarded from this function's contract.
        unsafe { Self::secondary_parity(page, alloc_count) }
    }

    /// Returns the policy-specific active free-list head for popping from `page`.
    ///
    /// The decision is centralized here so the allocator keeps one SSOT for the
    /// random-preserve policy instead of reimplementing the same parity check in
    /// allocation paths. Because pops require a non-empty head, `secondary_free`
    /// is selected only when it currently holds at least one block.
    ///
    /// # Safety
    /// `page` must point at live, initialized page metadata and stay live for
    /// the call. `alloc_count` is the page's current allocation count, used
    /// only to derive the preference; a wrong value changes which list is
    /// chosen, never whether the chosen head is valid.
    #[inline(always)]
    pub unsafe fn choose_free_head(
        page: *mut Page,
        alloc_count: usize,
        randomized: bool,
    ) -> (Option<NonNull<Block>>, bool) {
        // SAFETY: every read below is of `page`'s own header, which this
        // function's contract guarantees is live and initialized; the
        // `prefer_secondary_free` call forwards that same contract unchanged.
        let has_secondary = unsafe { (*page).secondary_free }.is_some();
        let randomized = randomized || has_secondary;
        let use_secondary = randomized
            && has_secondary
            && (unsafe { (*page).free }.is_none()
                || unsafe { Self::prefer_secondary_free(page, alloc_count) });
        let head = if use_secondary {
            unsafe { (*page).secondary_free }
        } else {
            unsafe { (*page).free }
        };
        (head, use_secondary)
    }

    /// Returns the target free-list head for pushing a freed or reclaimed block
    /// onto `page`.
    ///
    /// Unlike [`Self::choose_free_head`] (which must pick a non-empty list for
    /// pops), pushes on a randomized page select between `free` and
    /// `secondary_free` by parity even when `secondary_free` is currently
    /// `None`, so `secondary_free` is continuously re-populated after initial
    /// exhaustion rather than permanently degrading to deterministic LIFO.
    ///
    /// # Safety
    ///
    /// Same contract as [`Self::choose_free_head`].
    #[inline(always)]
    pub unsafe fn choose_push_head(
        page: *mut Page,
        alloc_count: usize,
        randomized: bool,
    ) -> (Option<NonNull<Block>>, bool) {
        // SAFETY: `page` is live initialized page metadata per this function's
        // contract.
        let has_secondary = unsafe { (*page).secondary_free }.is_some();
        let randomized = randomized || has_secondary;
        let use_secondary = randomized && unsafe { Self::secondary_parity(page, alloc_count) };
        let head = if use_secondary {
            unsafe { (*page).secondary_free }
        } else {
            unsafe { (*page).free }
        };
        (head, use_secondary)
    }
}

/// Asserts that `addr` is a properly-aligned block address within the given
/// page bounds, aborting on any violation.
///
/// This is the **SSOT** for the block-in-page safety check shared by:
/// - [`super::init`]: validating free-list head and next pointers in `pop_block`
/// - [`super::reclaim`]: validating reclaimed cross-thread free chain nodes
///
/// Non-generic — takes only `usize` values — so the check compiles once and
/// is shared across every generic context that calls the init/reclaim paths.
///
/// # Arguments
///
/// * `addr` — address of the block being validated
/// * `block_size` — stride of blocks in this page
/// * `page_start` — inclusive start address of the page
/// * `page_end` — exclusive end address of the page (`page_start + ALLOC_PAGE_BYTES`)
/// * `error` — abort message emitted on any violation
#[inline(always)]
pub(in crate::types) fn assert_block_in_page(
    addr: usize,
    block_size: usize,
    page_start: usize,
    page_end: usize,
    error: &'static str,
) {
    if !block_in_page(addr, block_size, page_start, page_end) {
        abort_on_corruption(error);
    }
}

/// Returns `true` when `addr` is `MIN_BLOCK_SIZE`-aligned and `[addr, addr + block_size)`
/// lies inside `[page_start, page_end)` without integer overflow.
#[inline(always)]
#[must_use]
pub(crate) const fn block_in_page(
    addr: usize,
    block_size: usize,
    page_start: usize,
    page_end: usize,
) -> bool {
    let Some(span) = page_end.checked_sub(page_start) else {
        return false;
    };
    let Some(max_offset) = span.checked_sub(block_size) else {
        return false;
    };
    addr.wrapping_sub(page_start) <= max_offset && (addr & (MIN_BLOCK_SIZE - 1)) == 0
}

#[cfg(test)]
mod tests {
    use super::{MIN_BLOCK_SIZE, block_in_page};

    #[test]
    fn block_in_page_rejects_wraparound_bounds_and_misalignment() {
        let start = 0x10000;
        let end = start + 0x1000;
        assert!(block_in_page(start, MIN_BLOCK_SIZE, start, end));
        assert!(block_in_page(
            end - MIN_BLOCK_SIZE,
            MIN_BLOCK_SIZE,
            start,
            end
        ));
        assert!(!block_in_page(
            start - MIN_BLOCK_SIZE,
            MIN_BLOCK_SIZE,
            start,
            end
        ));
        assert!(!block_in_page(end, MIN_BLOCK_SIZE, start, end));
        assert!(!block_in_page(start + 1, MIN_BLOCK_SIZE, start, end));
        assert!(!block_in_page(usize::MAX - 15, 16, start, end));
        assert!(!block_in_page(start, 0x2000, start, end));
        assert!(!block_in_page(start, MIN_BLOCK_SIZE, end, start));
        assert!(!block_in_page(0, MIN_BLOCK_SIZE, 1, usize::MAX));
        assert!(block_in_page(0, MIN_BLOCK_SIZE, 0, usize::MAX));
    }
}
