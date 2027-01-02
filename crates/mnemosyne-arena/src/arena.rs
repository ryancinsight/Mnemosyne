//! Global arena operations coordinating large and huge allocations.

use crate::segment::alloc::decommit_mapping_slack;
use crate::segment::{HasSegmentPool, deallocate_segment};
use mnemosyne_core::align::checked_align_up;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, MAX_ALLOC_SIZE, SEGMENT_ALIGN, SEGMENT_SIZE};
use mnemosyne_core::quantity::{HugeMappingBytes, RequestedBytes};
use mnemosyne_core::types::Segment;
use mnemosyne_core::validation::is_valid_alloc_request;
use mnemosyne_core::{Align, OS_PAGE_BYTES};

mod huge_allocation;
pub use huge_allocation::{HugeAllocation, allocate_large_or_huge_on_node};

/// Derives the backend request layout for a large/huge allocation: the total
/// mapping size (`size` plus `SEGMENT_ALIGN` rounding room plus
/// `max(align, ALLOC_PAGE_BYTES)` prefix room) and the effective alignment.
///
/// Returns `None` when the request is invalid (`is_valid_alloc_request`) or
/// the padded total would exceed `MAX_ALLOC_SIZE` / overflow.
#[inline(always)]
fn derive_large_or_huge_layout(size: usize, align: usize) -> Option<(usize, usize)> {
    if !is_valid_alloc_request(size, align) {
        return None;
    }
    let extra = core::cmp::max(align, ALLOC_PAGE_BYTES);
    let total_alloc_size = size
        .checked_add(SEGMENT_ALIGN)
        .and_then(|val| val.checked_add(extra))
        .and_then(|val| checked_align_up(val, OS_PAGE_BYTES))?;

    if total_alloc_size <= MAX_ALLOC_SIZE {
        Some((total_alloc_size, align))
    } else {
        None
    }
}

/// Payload bytes a `SEGMENT_SIZE` chunk must hold before it is worth a huge page.
///
/// A huge page is zeroed and resident whole, so a 20 KiB payload on one costs
/// 2 MiB of memory and about 65 us of zeroing against 4 us for its base pages.
/// First touch breaks even near a sixth of the chunk; at half it is 2.6 times
/// faster on the huge page (79 us against 207 us for 1 MiB) and a column walk
/// gains 7 %. Half also bounds resident memory at twice the payload.
const HUGE_PAGE_MIN_FILL: usize = SEGMENT_SIZE / 2;

/// The `[start, end)` range of a fresh large/huge mapping worth backing with
/// huge pages, or `None` when no chunk is at least half payload.
///
/// `raw_addr`/`mapping_end` bound the mapping and `[user_addr, payload_end)` is
/// the payload; chunks are `SEGMENT_SIZE`-aligned. Only the last chunk can be
/// sparsely filled: the prefix before `user_addr` is at most half a chunk, or a
/// whole one that holds no payload (alignment `SEGMENT_SIZE`). When the payload
/// starts in the mapping's first aligned chunk the range is extended down to
/// `raw_addr`, and when the last chunk is advised it is extended up to
/// `mapping_end`. That slack is never touched, and a mapping advised whole joins
/// its neighbours in one kernel mapping. A payload whose last chunk is sparse,
/// such as 2 MiB plus its header page, still splits: many tens of thousands of
/// those can reach Linux's default limit of 65,530 mappings per process.
fn huge_page_range(
    raw_addr: usize,
    user_addr: usize,
    payload_end: usize,
    mapping_end: usize,
) -> Option<(usize, usize)> {
    let first_chunk = user_addr & !(SEGMENT_SIZE - 1);
    let last_chunk = payload_end & !(SEGMENT_SIZE - 1);
    // The kernel cannot back a chunk that runs past the mapping.
    let last_fits = mapping_end - last_chunk >= SEGMENT_SIZE;
    let last_fill = payload_end - core::cmp::max(last_chunk, user_addr);
    let end = if last_fits && last_fill >= HUGE_PAGE_MIN_FILL {
        mapping_end
    } else {
        last_chunk
    };
    if end <= first_chunk {
        return None;
    }
    let head_is_slack = first_chunk - raw_addr < SEGMENT_SIZE;
    Some((if head_is_slack { raw_addr } else { first_chunk }, end))
}

/// Advises huge pages for the part of a fresh large/huge mapping that its
/// payload fills (see [`huge_page_range`]).
///
/// This must run before the segment header is written: that write faults the
/// first chunk in, on a base page if the advice is not in place yet.
///
/// # Safety
///
/// `raw_ptr` must be the base of a live `mapping_size`-byte mapping from `B`
/// derived for a `size`-byte payload at `alignment`.
#[inline]
unsafe fn advise_payload_huge_pages<B: HasSegmentPool>(
    raw_ptr: *mut u8,
    mapping_size: usize,
    alignment: usize,
    size: usize,
) {
    let raw_addr = raw_ptr.addr();
    // `None` only on address overflow, which initialization then reports.
    let Some(user_addr) = payload_address(raw_addr, alignment) else {
        return;
    };
    // The OS maps whole pages, so the last partial page belongs to the mapping.
    let (Some(payload_end), Some(mapping_end)) = (
        user_addr.checked_add(size),
        raw_addr
            .checked_add(mapping_size)
            .and_then(|end| checked_align_up(end, OS_PAGE_BYTES)),
    ) else {
        return;
    };
    if let Some((start, end)) = huge_page_range(raw_addr, user_addr, payload_end, mapping_end) {
        // SAFETY: `start` is the page-aligned mapping base or a
        // `SEGMENT_SIZE`-aligned address above it, and `end` is a
        // `SEGMENT_SIZE`-aligned address no greater than `mapping_end` or
        // the page-aligned `mapping_end`, so the range lies inside the live mapping.
        let _advised = unsafe { B::advise_huge_pages(raw_ptr.map_addr(|_| start), end - start) };
    }
}

/// Whether the cached huge mapping behind `segment` can hold `size` bytes at
/// `alignment`.
///
/// `derive_large_or_huge_layout` reserves `SEGMENT_ALIGN` of rounding room for
/// a base address it cannot know yet. A cached mapping has its base, so what it
/// did not need for rounding (1 MiB on average) is payload room. Every mapping
/// at least as long as the derived layout satisfies this.
///
/// # Safety
///
/// `segment` must be a live, initialized huge segment the caller owns.
#[inline]
unsafe fn huge_segment_holds(segment: *mut Segment, size: usize, alignment: usize) -> bool {
    // SAFETY: per this function's contract the header is live and unaliased.
    let (raw_addr, mapping_size) = unsafe {
        (
            (*segment).raw_alloc_ptr.addr(),
            (*segment).huge_mapping_bytes.get(),
        )
    };
    payload_address(raw_addr, alignment)
        .and_then(|user_addr| user_addr.checked_add(size))
        .zip(raw_addr.checked_add(mapping_size))
        .is_some_and(|(payload_end, mapping_end)| payload_end <= mapping_end)
}

/// The payload address of a large/huge mapping at `raw_addr`: past the
/// `SEGMENT_ALIGN`-aligned header page, rounded up to `alignment`.
#[inline(always)]
fn payload_address(raw_addr: usize, alignment: usize) -> Option<usize> {
    let aligned_addr = checked_align_up(raw_addr, SEGMENT_ALIGN)?;
    checked_align_up(aligned_addr.checked_add(ALLOC_PAGE_BYTES)?, alignment)
}

/// Performs the metadata initialization common to **both** fresh allocations and
/// cache-hit segments: computes the aligned user pointer, re-commits any
/// needed tail slack on cache hits, writes the metadata slot, and returns the
/// layout tuple `(user_ptr, aligned_addr, tail_slack_start, mapping_end)`.
///
/// # Safety
/// `raw_ptr` must be a live mapping of at least `total_alloc_size` bytes.
#[inline(always)]
unsafe fn init_segment_layout<B: HasSegmentPool>(
    raw_ptr: *mut u8,
    total_alloc_size: usize,
    alignment: usize,
    size: usize,
    is_cache_hit: bool,
) -> Option<(*mut u8, usize, usize, usize)> {
    let raw_addr = raw_ptr.addr();
    let aligned_addr = checked_align_up(raw_addr, SEGMENT_ALIGN)?;
    let aligned_ptr = raw_ptr.map_addr(|_| aligned_addr).cast::<Segment>();
    let user_addr = payload_address(raw_addr, alignment)?;
    let user_ptr = raw_ptr.map_addr(|_| user_addr);
    let metadata_addr = user_addr - core::mem::size_of::<*mut Segment>();
    let payload_end = user_addr.checked_add(size)?;
    let mapping_end = raw_addr.checked_add(total_alloc_size)?;

    debug_assert_eq!(
        user_addr % core::mem::align_of::<*mut Segment>(),
        0,
        "user pointer must be aligned to *mut Segment"
    );
    debug_assert!(
        metadata_addr >= aligned_addr && metadata_addr < user_addr,
        "metadata slot {metadata_addr:#x} must remain inside reserved prefix"
    );
    debug_assert!(
        payload_end <= mapping_end,
        "payload end {payload_end:#x} must remain inside backend mapping end {mapping_end:#x}"
    );

    if is_cache_hit {
        // Re-commit before writing `metadata_slot` or `requested_bytes`.
        // SAFETY: `aligned_ptr` is an exclusively owned cached huge mapping.
        if !unsafe {
            recommit_huge_tail_if_needed::<B>(raw_ptr, aligned_ptr, payload_end, mapping_end)
        } {
            return None;
        }
    }

    // Write the back-pointer and update requested_bytes (live for both paths).
    // SAFETY: `aligned_ptr` was just computed as the SEGMENT_ALIGN-aligned
    // base of the live mapping `raw_ptr`; `metadata_slot` is the word
    // immediately before `user_ptr`, inside the committed reserved prefix.
    unsafe {
        (*aligned_ptr).requested_bytes = RequestedBytes::new(size);
        user_ptr.cast::<*mut Segment>().sub(1).write(aligned_ptr);
    }

    let tail_slack_start = checked_align_up(payload_end, ALLOC_PAGE_BYTES)?;
    Some((user_ptr, aligned_addr, tail_slack_start, mapping_end))
}

/// Re-commits tail slack on a cached huge segment if `payload_end` exceeds the
/// prior committed end.
///
/// # Safety
///
/// `raw_ptr` and `aligned_ptr` must refer to a live, exclusively owned cached
/// huge mapping ending at `mapping_end`.
#[inline]
unsafe fn recommit_huge_tail_if_needed<B: HasSegmentPool>(
    raw_ptr: *mut u8,
    aligned_ptr: *mut Segment,
    payload_end: usize,
    mapping_end: usize,
) -> bool {
    // SAFETY: `aligned_ptr` is the live, exclusively owned segment header.
    let tail_decommitted = unsafe { (*aligned_ptr).huge_decommitted_tail_bytes() };
    if tail_decommitted == 0 {
        return true;
    }
    let Some(committed_end) = mapping_end.checked_sub(tail_decommitted) else {
        return false;
    };
    if payload_end <= committed_end {
        return true;
    }
    let target = checked_align_up(payload_end, ALLOC_PAGE_BYTES)
        .map_or(mapping_end, |aligned| aligned.min(mapping_end));
    // SAFETY: `[committed_end, target)` is a page-aligned subrange of `raw_ptr`.
    if !unsafe { B::commit(raw_ptr.map_addr(|_| committed_end), target - committed_end) } {
        return false;
    }
    // SAFETY: `aligned_ptr` is exclusively owned and `[committed_end, target)` is committed.
    unsafe { (*aligned_ptr).set_huge_decommitted_tail_bytes(mapping_end - target) };
    true
}

/// Initialises the segment header and shared metadata for a large/huge
/// allocation, dispatching between fresh (new OS mapping) and cached
/// (pool reuse) cases.
///
/// For fresh mappings the invariant header fields (`raw_alloc_ptr`,
/// `numa_node`, `huge_mapping_bytes`) are written once before the shared layout
/// computation. For cached mappings those fields are already live, so only
/// `requested_bytes` and the back-pointer are refreshed.
///
/// # Safety
///
/// `raw_ptr` must be a live mapping of at least `total_alloc_size` bytes.
/// When `is_cache_hit` is `false` the region must be freshly allocated with
/// no prior segment header; when `true` the segment header must be valid
/// and previously initialised.
#[inline(always)]
unsafe fn initialize_large_or_huge_segment<B: HasSegmentPool>(
    raw_ptr: *mut u8,
    total_alloc_size: usize,
    alignment: usize,
    size: usize,
    is_cache_hit: bool,
    numa_node: themis::NumaNodeId,
) -> Option<(*mut u8, usize, usize, usize)> {
    if !is_cache_hit {
        let aligned_addr = checked_align_up(raw_ptr.addr(), SEGMENT_ALIGN)?;
        let aligned_ptr = raw_ptr.map_addr(|_| aligned_addr).cast::<Segment>();
        // SAFETY: fresh mapping — write invariant header fields once.
        unsafe {
            Segment::initialize(aligned_ptr, raw_ptr, numa_node);
            (*aligned_ptr).huge_mapping_bytes = HugeMappingBytes::new(total_alloc_size);
        }
    }
    // Shared: compute layout, recommit if needed, set metadata, write back-pointer.
    // SAFETY: forwarded from this function's contract.
    unsafe { init_segment_layout::<B>(raw_ptr, total_alloc_size, alignment, size, is_cache_hit) }
}

/// Shared large/huge allocation path returning `(user_ptr, segment_ptr, numa_node, is_fresh)`.
///
/// When `requested_node` is `Some(node)`, reuse stays strictly on `node` and
/// fresh OS mappings are bound via `bind_segment_to_numa_node` before huge-page
/// advice and header initialization.
pub(super) fn allocate_large_or_huge_inner<B: HasSegmentPool>(
    size: usize,
    align: usize,
    requested_node: Option<themis::NumaNodeId>,
    decommit_slack: bool,
) -> Option<(
    core::ptr::NonNull<u8>,
    core::ptr::NonNull<Segment>,
    themis::NumaNodeId,
    bool,
)> {
    let (total_alloc_size, alignment) = derive_large_or_huge_layout(size, align)?;

    let (cached, target_node) = match requested_node {
        Some(node) => {
            // SAFETY: `B: HasSegmentPool` exposes a valid global huge pool;
            // `pop_fitting_on_node` returns either `None` or a segment it
            // exclusively transfers to this caller from `node`.
            let seg = unsafe {
                B::global_huge_pool().pop_fitting_on_node(total_alloc_size, node, &|segment| {
                    // SAFETY: the pool hands over a live segment it owns exclusively.
                    (*segment).numa_node == node
                        && ((*segment).huge_mapping_bytes.get() >= total_alloc_size
                            || huge_segment_holds(segment, size, alignment))
                })
            };
            (seg, node)
        }
        None => {
            let current = crate::numa::current_numa_node();
            // SAFETY: `B: HasSegmentPool` exposes a valid global huge pool;
            // `pop_fitting` returns either `None` or a segment it exclusively
            // transfers to this caller.
            let seg = unsafe {
                B::global_huge_pool().pop_fitting(total_alloc_size, current, &|segment| {
                    // SAFETY: the pool hands over a live segment it owns exclusively.
                    (*segment).huge_mapping_bytes.get() >= total_alloc_size
                        || huge_segment_holds(segment, size, alignment)
                })
            };
            (seg, current)
        }
    };
    let is_cache_hit = cached.is_some();

    let (raw_ptr, block_size, actual_node) = match cached {
        Some(segment) => {
            // SAFETY: `segment` was just popped from the huge pool, so it points
            // to a valid, initialized, exclusively-owned `Segment` whose header
            // fields (`raw_alloc_ptr`, `huge_mapping_bytes`, `numa_node`) are live.
            unsafe {
                let node = match requested_node {
                    Some(req) => req,
                    None => (*segment).numa_node,
                };
                (
                    (*segment).raw_alloc_ptr,
                    (*segment).huge_mapping_bytes.get(),
                    node,
                )
            }
        }
        None => {
            // SAFETY: `total_alloc_size <= MAX_ALLOC_SIZE` is non-zero (validated
            // by `derive_large_or_huge_layout`); `B::allocate` is the backend's
            // raw mapping primitive and the null result is handled below.
            let ptr = unsafe { crate::mapping::map_unadvised::<B>(total_alloc_size) };
            if ptr.is_null() {
                return None;
            }
            if let Some(node) = requested_node {
                // Bind before huge-page advice or first touch so pages fault on `node`.
                // SAFETY: `ptr` is a freshly mapped, unshared region of
                // `total_alloc_size` bytes.
                unsafe { crate::numa::bind_segment_to_numa_node(ptr, total_alloc_size, node) };
            }
            // SAFETY: `ptr` is the fresh `total_alloc_size`-byte mapping
            // `derive_large_or_huge_layout` sized for this payload.
            unsafe { advise_payload_huge_pages::<B>(ptr, total_alloc_size, alignment, size) };
            (ptr, total_alloc_size, target_node)
        }
    };

    // SAFETY: `raw_ptr` is a live mapping of at least `block_size` bytes (either a
    // pooled segment's recorded mapping or a fresh `B::allocate`), and
    // `is_cache_hit` correctly distinguishes the two so the header is only
    // re-initialized for fresh mappings.
    let (user_ptr, aligned_addr, tail_slack_start, mapping_end) = match unsafe {
        initialize_large_or_huge_segment::<B>(
            raw_ptr,
            block_size,
            alignment,
            size,
            is_cache_hit,
            actual_node,
        )
    } {
        Some(val) => val,
        None => {
            // SAFETY: `raw_ptr`/`block_size` name the mapping just acquired above;
            // releasing it on the initialization-failure path matches the
            // allocating backend `B`.
            let _released = unsafe { crate::mapping::unmap::<B>(raw_ptr, block_size) };
            return None;
        }
    };

    // Only decommit slack on newly allocated blocks from the OS to save syscalls
    if !is_cache_hit && decommit_slack {
        // SAFETY: `[raw_ptr, aligned_addr)` precedes the header and
        // `[tail_slack_start, mapping_end)` succeeds the user payload, so
        // neither holds allocator or user data; both stay inside the fresh
        // mapping released by `B::deallocate(raw_ptr, block_size)` on
        // the free path, and the head bounds are page-aligned (`raw_ptr` from
        // `B::allocate`, `aligned_addr` a `SEGMENT_ALIGN` multiple).
        let tail_decommitted = unsafe {
            decommit_mapping_slack::<B>(raw_ptr, aligned_addr, tail_slack_start, mapping_end)
        };
        if tail_decommitted > 0 {
            // SAFETY: `aligned_addr` is the exclusively owned segment header.
            unsafe {
                (*raw_ptr.map_addr(|_| aligned_addr).cast::<Segment>())
                    .set_huge_decommitted_tail_bytes(tail_decommitted);
            }
        }
    }

    let aligned_ptr = raw_ptr.map_addr(|_| aligned_addr).cast::<Segment>();
    Some((
        core::ptr::NonNull::new(user_ptr)?,
        core::ptr::NonNull::new(aligned_ptr)?,
        actual_node,
        !is_cache_hit,
    ))
}

/// Allocates a block of memory of the given size and alignment.
///
/// If the request can be represented by a small size class (up to
/// `MAX_SMALL_ALLOC_SIZE`, subject to alignment), it should be routed through
/// the thread-local allocator instead of this global arena.
///
/// # Safety
///
/// This function is unsafe because it allocates raw virtual memory and performs
/// low-level pointer arithmetic. Callers must guarantee:
/// - `size` is non-zero.
/// - `align` is a non-zero power of two.
/// - `align <= SEGMENT_SIZE` (to ensure the small-free classifier can safely
///   recover the segment header via segment rounding or the metadata slot).
/// - The returned pointer must be deallocated using `deallocate_large_or_huge`
///   with the same memory backend `B`.
pub unsafe fn allocate_large_or_huge<B: HasSegmentPool>(
    size: usize,
    align: usize,
    decommit_slack: bool,
) -> *mut u8 {
    // SAFETY: forwarded unchanged; callers ignore the freshness flag.
    unsafe { allocate_large_or_huge_with_freshness::<B>(size, align, decommit_slack).0 }
}

/// Allocates a block of memory using typed request size and alignment wrappers.
///
/// Naming the two integer roles separately stops `(size, align)` from being
/// transposed at the call site:
///
/// ```compile_fail,E0308
/// use mnemosyne_arena::allocate_large_or_huge_request;
/// use mnemosyne_backend::MemoryBackendWrapper;
/// use mnemosyne_core::{Align, RequestedBytes};
///
/// let size = RequestedBytes::new(4 * 1024 * 1024);
/// let align = Align::CACHE_LINE;
/// // SAFETY: intentionally transposed to verify compile-time rejection.
/// let _ptr = unsafe {
///     allocate_large_or_huge_request::<MemoryBackendWrapper>(align, size, false)
/// };
/// ```
///
/// # Safety
///
/// Same contract as [`allocate_large_or_huge`], except that `align` is already
/// guaranteed to be a non-zero power of two by [`Align`]. Callers must still
/// guarantee:
/// - `size.get()` is non-zero.
/// - `align.as_usize() <= SEGMENT_SIZE`.
/// - The returned pointer must be deallocated using [`deallocate_large_or_huge`]
///   with the same memory backend `B`.
#[inline]
pub unsafe fn allocate_large_or_huge_request<B: HasSegmentPool>(
    size: RequestedBytes,
    align: Align,
    decommit_slack: bool,
) -> *mut u8 {
    // SAFETY: forwarded unchanged; `Align` already guarantees a non-zero power of two.
    unsafe { allocate_large_or_huge::<B>(size.get(), align.as_usize(), decommit_slack) }
}

/// Like [`allocate_large_or_huge`], also returning whether the allocation came
/// from a fresh OS mapping (`true`) rather than a recycled huge-pool segment
/// (`false`).
///
/// # Safety
///
/// Same contract as [`allocate_large_or_huge`].
pub unsafe fn allocate_large_or_huge_with_freshness<B: HasSegmentPool>(
    size: usize,
    align: usize,
    decommit_slack: bool,
) -> (*mut u8, bool) {
    match allocate_large_or_huge_inner::<B>(size, align, None, decommit_slack) {
        Some((ptr, _segment, _node, fresh)) => (ptr.as_ptr(), fresh),
        None => (core::ptr::null_mut(), false),
    }
}

/// Resolves and validates the segment header for a large/huge deallocation.
///
/// Returns `(segment_ptr, raw_alloc_ptr, huge_size)` for valid inputs, or
/// `None` when `ptr` is null and the caller did not supply `segment_ptr`.
///
/// This is the non-`B`-sensitive preamble shared by all backends: segment
/// resolution uses only raw pointer arithmetic and field reads, so it compiles
/// once regardless of the `B` monomorphization axis.
#[inline]
fn resolve_huge_dealloc_segment(
    ptr: *mut u8,
    segment_ptr: *mut Segment,
) -> Option<(*mut Segment, *mut u8, usize)> {
    let resolved_segment_ptr = if segment_ptr.is_null() {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: the large/huge allocation path writes the owning `Segment`
        // pointer into the pointer-aligned metadata slot immediately preceding
        // `ptr`; this read recovers that candidate pointer for validation.
        let resolved = unsafe { mnemosyne_core::types::huge_back_pointer(ptr) };
        if resolved.is_null() || (resolved as usize) & (SEGMENT_ALIGN - 1) != 0 {
            mnemosyne_core::abort::abort_on_corruption(
                "Corrupt segment pointer detected in metadata slot",
            );
        }
        resolved
    } else {
        segment_ptr
    };

    // SAFETY: `resolved_segment_ptr` is either the caller-supplied segment
    // pointer or the validated metadata-slot back-pointer recovered above.
    let segment = unsafe { &mut *resolved_segment_ptr };
    let raw_ptr = segment.raw_alloc_ptr;
    let aligned_addr = resolved_segment_ptr as usize;

    if raw_ptr.is_null()
        || aligned_addr < raw_ptr as usize
        || aligned_addr - (raw_ptr as usize) >= SEGMENT_ALIGN
    {
        mnemosyne_core::abort::abort_on_corruption("Corrupt segment header invariants detected");
    }

    let huge_size = segment.huge_mapping_bytes.get();
    Some((resolved_segment_ptr, raw_ptr, huge_size))
}

/// Frees a memory block that was allocated directly from the global arena.
///
/// # Safety
///
/// This function is unsafe because it performs raw pointer dereferencing and
/// releases OS-level memory mappings. Callers must guarantee:
/// - `ptr` must be a pointer returned by a previous call to `allocate_large_or_huge`
///   or be a block from a valid segment.
/// - If `segment_ptr` is null, `ptr` must be preceded by a valid pointer-aligned
///   metadata slot containing the pointer to the owning `Segment`.
/// - If `segment_ptr` is non-null, it must point to the valid `Segment` that owns `ptr`.
/// - The backend `B` must match the backend used to allocate the block.
#[must_use = "ignoring the release result drops the backend failure signal; bind it to `_released` when no recovery is possible"]
pub unsafe fn deallocate_large_or_huge<B: HasSegmentPool>(
    ptr: *mut u8,
    segment_ptr: *mut Segment,
) -> bool {
    let (resolved_segment_ptr, raw_ptr, huge_size) =
        match resolve_huge_dealloc_segment(ptr, segment_ptr) {
            Some(val) => val,
            None => return false,
        };

    if huge_size > 0 {
        // It is a huge allocation. Try to cache it first.
        // SAFETY: `resolved_segment_ptr` was validated by
        // `resolve_huge_dealloc_segment` and still names the live segment
        // exclusively owned by this deallocation path.
        let node = unsafe { (*resolved_segment_ptr).numa_node };
        // SAFETY: `resolved_segment_ptr` is a valid, initialized huge-allocation
        // segment exclusively owned here; `try_push` either takes ownership into
        // the pool (returns true) or leaves it untouched (returns false).
        if unsafe { B::global_huge_pool().try_push(resolved_segment_ptr, node) } {
            return true;
        }
        // SAFETY: the pool declined to cache this huge segment, so `raw_ptr`/
        // `huge_size` name its still-live OS mapping, released here through the
        // allocating backend `B`.
        unsafe { crate::mapping::unmap::<B>(raw_ptr, huge_size) }
    } else {
        // It is a standard segment containing page allocations.
        // Return it to the global segment pool.
        // SAFETY: deallocate_segment is safe as resolved_segment_ptr is valid and owned by us.
        unsafe { deallocate_segment::<B>(resolved_segment_ptr) };
        true
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, target_os = "linux", target_pointer_width = "64", not(miri)))]
mod huge_4gib_tests;
