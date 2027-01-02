//! Layout constants for the Mnemosyne memory allocator.
//!
//! Raw `usize` constants stay available for bitmask address rounding
//! (`addr & !(SEGMENT_SIZE - 1)`) and layout arithmetic. Alignments have
//! parallel [`crate::Align`] constants, and core sizes have parallel exact
//! [`crate::quantity::Information`] (`Byte`) constants backed by `aequitas`.

use crate::align::Align;
use crate::quantity::Information;

const fn exact_bytes_info(bytes: usize) -> Information<usize> {
    match bytes.checked_mul(8) {
        Some(bits) => Information::from_base(bits),
        None => panic!("constant byte count overflows Information<usize> bits"),
    }
}

/// The size of a segment (2MB).
pub const SEGMENT_SIZE: usize = 2 * 1024 * 1024;

/// [`SEGMENT_SIZE`] as an exact `aequitas` [`Information`] count.
pub const SEGMENT_INFORMATION: Information<usize> = exact_bytes_info(SEGMENT_SIZE);

/// The alignment of a segment (2MB).
pub const SEGMENT_ALIGN: usize = SEGMENT_SIZE;

/// [`SEGMENT_ALIGN`] as an alignment, so it cannot be passed where a byte
/// length is required.
///
/// # Safety invariant
///
/// `SEGMENT_ALIGN` is a non-zero power of two because it equals
/// `SEGMENT_SIZE`, which the assertions below require to be a power of two.
// SAFETY: `SEGMENT_ALIGN` equals `SEGMENT_SIZE`, a non-zero power of two
// (asserted below), which is the precondition of `Align::new_unchecked`.
pub const SEGMENT_ALIGNMENT: Align = unsafe { Align::new_unchecked(SEGMENT_ALIGN) };

/// The allocator's page, 64 KiB.
///
/// This is not the operating-system page. Binding and first-touch use
/// [`OS_PAGE_BYTES`].
pub const ALLOC_PAGE_BYTES: usize = 64 * 1024;

/// [`ALLOC_PAGE_BYTES`] as an exact `aequitas` [`Information`] count.
pub const ALLOC_PAGE_INFORMATION: Information<usize> = exact_bytes_info(ALLOC_PAGE_BYTES);

/// Minimum native operating-system page, in bytes.
///
/// Distinct from [`ALLOC_PAGE_BYTES`]. Guard installation and OS allocation
/// alignment use this minimum; a host with 16 KiB pages rounds a request up
/// to its real page, which is what `system_page_size` already does.
pub const OS_PAGE_BYTES: usize = 4096;

/// [`OS_PAGE_BYTES`] as an exact `aequitas` [`Information`] count.
pub const OS_PAGE_INFORMATION: Information<usize> = exact_bytes_info(OS_PAGE_BYTES);

/// [`ALLOC_PAGE_BYTES`] as an alignment.
///
/// # Safety invariant
///
/// `ALLOC_PAGE_BYTES` is a non-zero power of two, asserted below.
// SAFETY: `ALLOC_PAGE_BYTES` is a non-zero power of two (asserted below),
// which is the precondition of `Align::new_unchecked`.
pub const ALLOC_PAGE_ALIGNMENT: Align = unsafe { Align::new_unchecked(ALLOC_PAGE_BYTES) };

/// The shift amount corresponding to ALLOC_PAGE_BYTES (e.g. 16 for 64KB).
pub const PAGE_SHIFT: usize = ALLOC_PAGE_BYTES.trailing_zeros() as usize;

/// The alignment of a page (64KB).
pub const PAGE_ALIGN: usize = ALLOC_PAGE_BYTES;

/// The number of pages per segment (32).
pub const PAGES_PER_SEGMENT: usize = SEGMENT_SIZE / ALLOC_PAGE_BYTES;

/// The maximum size of a small allocation class (16KB).
///
/// Raised from 8KB (MN-461): a request above this ceiling takes the
/// large/huge path, which maps `size + SEGMENT_ALIGN + ALLOC_PAGE_BYTES` per
/// allocation, so every 8-16KB object reserved its own ~2MB segment and
/// paid 41 ns against 2.6 ns on the class path. Four classes (10240,
/// 12288, 14336, 16384) now pack four to twelve blocks per 64KB page.
pub const MAX_SMALL_ALLOC_SIZE: usize = 16 * 1024;

/// [`MAX_SMALL_ALLOC_SIZE`] as an exact `aequitas` [`Information`] count.
pub const MAX_SMALL_ALLOC_INFORMATION: Information<usize> = exact_bytes_info(MAX_SMALL_ALLOC_SIZE);

/// Maximum size served by the medium multi-page slab tier (512 KiB).
pub const MAX_MEDIUM_ALLOC_SIZE: usize = 512 * 1024;

/// [`MAX_MEDIUM_ALLOC_SIZE`] as an exact `aequitas` [`Information`] count.
pub const MAX_MEDIUM_ALLOC_INFORMATION: Information<usize> =
    exact_bytes_info(MAX_MEDIUM_ALLOC_SIZE);

/// Maximum contiguous 64 KiB pages in a single medium-slab run (`8`).
pub const MAX_MEDIUM_RUN_PAGES: usize = MAX_MEDIUM_ALLOC_SIZE / ALLOC_PAGE_BYTES;

const _: () = assert!(MAX_MEDIUM_RUN_PAGES == 8 && MAX_MEDIUM_RUN_PAGES < PAGES_PER_SEGMENT);

/// The smallest size-class block, in bytes.
///
/// This is the allocation fast-path alignment ceiling: requests whose
/// alignment is no larger than this value can be served from small pages.
pub const MIN_BLOCK_SIZE: usize = 16;

/// [`MIN_BLOCK_SIZE`] as an exact `aequitas` [`Information`] count.
pub const MIN_BLOCK_INFORMATION: Information<usize> = exact_bytes_info(MIN_BLOCK_SIZE);

/// [`MIN_BLOCK_SIZE`] as an alignment. Requests whose alignment is no larger
/// than this are served from small pages without a stride check.
///
/// # Safety invariant
///
/// `MIN_BLOCK_SIZE` is a non-zero power of two, asserted below.
// SAFETY: `MIN_BLOCK_SIZE` is a non-zero power of two (asserted below), which
// is the precondition of `Align::new_unchecked`.
pub const MIN_BLOCK_ALIGNMENT: Align = unsafe { Align::new_unchecked(MIN_BLOCK_SIZE) };

/// Maximum single allocation payload size accepted by public allocation entry points.
///
/// This mirrors Rust `Layout`'s pointer-offset safety bound: allocated object
/// sizes must not exceed `isize::MAX`.
pub const MAX_ALLOC_SIZE: usize = isize::MAX as usize;

/// The total number of small size classes.
///
/// Raised from 48 to 52 (MN-REF-1): the 8–16 KB range is now subdivided
/// into 1024-byte steps instead of 2048-byte steps, reducing worst-case
/// internal fragmentation from 25% to 12.5% for scientific workloads that
/// allocate in the 8–16 KB band (FFT buffers, simulation cells, etc.).
pub const NUM_SIZE_CLASSES: usize = 52;

/// The maximum number of segments retained in the global pool (compile-time limit).
pub const MAX_RETAINED_SEGMENTS_LIMIT: usize = 1024;

// Compile-time structural invariant checks.
//
// These `const _: () = assert!(...)` items are evaluated by the compiler
// before any code is generated, so any constant drift that breaks an
// allocator-wide layout assumption produces a hard build failure rather
// than a silent runtime fault. They cost zero bytes and zero instructions.

/// `SEGMENT_SIZE` and `ALLOC_PAGE_BYTES` must be powers of two so the bitmask-based
/// address rounding (`addr & !(SEGMENT_SIZE - 1)`, `addr & !(ALLOC_PAGE_BYTES - 1)`)
/// produces the correct base address.
const _: () = assert!(
    SEGMENT_SIZE.is_power_of_two(),
    "SEGMENT_SIZE must be a power of two for bitmask address rounding"
);
const _: () = assert!(
    ALLOC_PAGE_BYTES.is_power_of_two(),
    "ALLOC_PAGE_BYTES must be a power of two for bitmask address rounding"
);

/// `SEGMENT_ALIGN` is referenced as both an alignment cap (rejecting larger
/// alignments in `is_valid_alloc_request`) and as the rounding modulus for
/// page-to-segment recovery. The two roles must agree on the same value.
const _: () = assert!(
    SEGMENT_ALIGN == SEGMENT_SIZE,
    "SEGMENT_ALIGN must equal SEGMENT_SIZE so the small-free classifier can recover the segment header by rounding"
);
const _: () = assert!(
    PAGE_ALIGN == ALLOC_PAGE_BYTES,
    "PAGE_ALIGN must equal ALLOC_PAGE_BYTES so page-base derivation matches the page array stride"
);

/// `PAGES_PER_SEGMENT * ALLOC_PAGE_BYTES == SEGMENT_SIZE` is the array-stride
/// derivation used by `Segment::initialize` and the small-free classifier.
const _: () = assert!(
    PAGES_PER_SEGMENT * ALLOC_PAGE_BYTES == SEGMENT_SIZE,
    "PAGES_PER_SEGMENT must tile SEGMENT_SIZE exactly with ALLOC_PAGE_BYTES strides"
);
const _: () = assert!(
    PAGES_PER_SEGMENT <= (u8::MAX as usize) + 1,
    "Page::page_index stores segment-local page indices in u8"
);

/// At least one page must be available for small allocations after Page 0
/// is reserved for segment metadata.
const _: () = assert!(
    PAGES_PER_SEGMENT >= 2,
    "PAGES_PER_SEGMENT must reserve Page 0 for metadata and leave at least one slicing page"
);

/// Every small allocation must fit inside a single page so `Page::initialize_free_list`
/// can lay out at least one block of every size class.
const _: () = assert!(
    MAX_SMALL_ALLOC_SIZE <= ALLOC_PAGE_BYTES,
    "MAX_SMALL_ALLOC_SIZE must fit inside one ALLOC_PAGE_BYTES"
);

/// `MAX_ALLOC_SIZE` is the public payload bound; it must be at least one
/// segment so `allocate_large_or_huge` can serve any request the
/// small-allocation path rejects.
const _: () = assert!(
    MAX_ALLOC_SIZE >= SEGMENT_SIZE,
    "MAX_ALLOC_SIZE must accept at least one segment-sized payload"
);

/// `NUM_SIZE_CLASSES` is the array dimension for per-class metadata
/// (`active_pages`, `full_pages`, `size_class_occupancy`); it must be
/// non-zero for the arrays to hold any state.
const _: () = assert!(
    NUM_SIZE_CLASSES > 0,
    "NUM_SIZE_CLASSES must be non-zero so per-class allocator arrays hold at least one entry"
);
const _: () = assert!(
    NUM_SIZE_CLASSES <= (u8::MAX as usize) + 1,
    "Page::size_class stores size-class indices in u8"
);

/// `MIN_BLOCK_SIZE` must divide `ALLOC_PAGE_BYTES` exactly so the densest page is
/// fully tiled with no trailing partial block, keeping the block-count
/// derivation above exact.
const _: () = assert!(
    ALLOC_PAGE_BYTES.is_multiple_of(MIN_BLOCK_SIZE),
    "MIN_BLOCK_SIZE must divide ALLOC_PAGE_BYTES exactly"
);

/// `MIN_BLOCK_SIZE` must be a power of two for alignment arithmetic.
const _: () = assert!(
    MIN_BLOCK_SIZE.is_power_of_two(),
    "MIN_BLOCK_SIZE must be a power of two for alignment checks"
);

/// `MAX_SMALL_ALLOC_SIZE` must be a power of two to simplify Lemire
/// reciprocal table bounds and keep the size-class table regular.
const _: () = assert!(
    MAX_SMALL_ALLOC_SIZE.is_power_of_two(),
    "MAX_SMALL_ALLOC_SIZE must be a power of two"
);
