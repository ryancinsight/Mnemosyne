use crate::{LocalAllocatorSelector, ThreadAllocator, ThreadAllocatorStats};
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::policy::AllocPolicy;
use mnemosyne_core::types::locate_segment;

/// Single-lookup variant of [`usable_size`]: returns `Some(usable_bytes)` if
/// `ptr` lies inside a registered Mnemosyne mapping, or `None` otherwise
/// (e.g. for ZST dangling pointers).
///
/// # Safety
///
/// Same contract as [`usable_size`], except unregistered non-null pointers
/// return `None` instead of aborting.
#[inline(always)]
pub unsafe fn try_usable_size(ptr: *mut u8) -> Option<usize> {
    if ptr.is_null() {
        return None;
    }
    let donor = mnemosyne_core::types::segment::registry::mapping_donor(ptr.addr());
    if donor.is_null() {
        return None;
    }
    // SAFETY: `donor` was returned by the registry for `ptr`'s live allocation.
    Some(unsafe { usable_size_with_donor(ptr, donor) })
}

/// Bounds-checked single-lookup variant of [`try_usable_size`]: uses
/// [`mapping_donor_checked`](mnemosyne_core::types::segment::registry::mapping_donor_checked)
/// (`Acquire` ordering plus `[mapping, mapping + len)` check) so trailing slack
/// of non-segment-multiple mappings returns `None`.
///
/// # Safety
///
/// Same contract as [`try_usable_size`], except trailing-slack pointers inside
/// a registered chunk are also safely rejected with `None`.
#[inline(always)]
pub unsafe fn try_usable_size_checked(ptr: *mut u8) -> Option<usize> {
    if ptr.is_null() {
        return None;
    }
    let donor = mnemosyne_core::types::segment::registry::mapping_donor_checked(ptr.addr());
    if donor.is_null() {
        return None;
    }
    // SAFETY: `donor` covers `ptr`'s exact registered `[mapping, mapping + len)`.
    Some(unsafe { usable_size_with_donor(ptr, donor) })
}

/// Computes the usable byte count of `ptr` using an already-resolved mapping
/// `donor` (avoiding a second ADR 0012 registry lookup).
///
/// # Safety
///
/// `ptr` must be a non-null live allocation inside the mapping owned by
/// `donor`, and `donor` must carry full mapping provenance covering `ptr`'s
/// segment header (or back-pointer slot for large/huge allocations).
#[inline(always)]
pub unsafe fn usable_size_with_donor(ptr: *mut u8, donor: *mut u8) -> usize {
    let addr = ptr.addr();
    let segment = donor
        .with_addr(addr & !(mnemosyne_core::constants::SEGMENT_SIZE - 1))
        .cast::<mnemosyne_core::types::Segment>();
    let page_index = (addr >> mnemosyne_core::constants::PAGE_SHIFT)
        & (mnemosyne_core::constants::PAGES_PER_SEGMENT - 1);
    if page_index > 0 {
        // SAFETY: `donor` came from the live registry entry covering `ptr`, so
        // `page_index` indexes an initialized page inside `segment`.
        let size = unsafe {
            (*mnemosyne_core::types::Page::page_in_segment(segment, page_index)).block_size
        }
        .as_usize();
        if size > 0 {
            return size;
        }
    }
    // SAFETY: `page.block_size == 0` or `page_index == 0` identifies a live
    // large/huge allocation whose donor provenance covers its back-pointer.
    unsafe { huge_allocation_size_with_donor(donor, ptr) }
}

/// Returns the actual usable byte count of the allocation at `ptr`.
///
/// For small allocations this returns the size-class block size (which
/// may exceed the original allocation request because Mnemosyne rounds
/// up to the next size class). For large/huge allocations it returns
/// the distance from `ptr` to the end of the recorded payload mapping.
/// Returns `0` for a null pointer.
///
/// Mirrors `mi_usable_size` (mimalloc) and `malloc_usable_size`
/// (glibc/jemalloc): the value is the maximum number of bytes the
/// caller may dereference through `ptr` without overflowing the
/// allocation. Useful for Rust `Vec<T>` capacity-rounding and for any
/// caller that wants to know the allocator's actual reservation
/// without doing a follow-up `realloc`.
///
/// # Safety
///
/// `ptr` must either be null or be a pointer previously returned by a
/// Mnemosyne allocation entry point. Calling this with a pointer that
/// originated from a different allocator is undefined behavior; the
/// function uses the same segment-rounding classification as
/// `thread_free` and dereferences the resulting segment header.
///
/// # Examples
///
/// ```
/// use mnemosyne_local::{thread_alloc, thread_free, usable_size};
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
///
/// // SAFETY: `p` is a live block from this allocator, which is exactly what
/// // `usable_size` requires; passing a foreign pointer is undefined behaviour.
/// unsafe {
///     let p = thread_alloc::<StandardPolicy, Backend>(100, 8);
///     assert!(!p.is_null());
///
///     // The answer is what the caller may dereference, not what it asked
///     // for: requests round up to a size class, so this is >= 100 and the
///     // whole reported span is writable.
///     let usable = usable_size(p);
///     assert!(usable >= 100);
///     p.write_bytes(0xFF, usable);
///
///     thread_free::<StandardPolicy, Backend>(p);
/// }
///
/// // Null reports zero rather than faulting.
/// // SAFETY: null is explicitly accepted by the contract.
/// assert_eq!(unsafe { usable_size(core::ptr::null_mut()) }, 0);
/// ```
#[inline(always)]
pub unsafe fn usable_size(ptr: *mut u8) -> usize {
    if ptr.is_null() {
        return 0;
    }

    // SAFETY: `ptr` is a non-null allocator-owned pointer per the `# Safety`
    // contract, satisfying `locate_segment`'s precondition.
    let (segment, page_index) = unsafe { locate_segment(ptr) };

    // `page_index == 0` must be tested *before* any page-metadata read, not
    // after. Page 0 is segment metadata and is never allocated from, so a zero
    // index means the user pointer is `SEGMENT_ALIGN`-aligned — which for a
    // huge allocation happens when its alignment request pushes the payload
    // onto a segment boundary past the header. `locate_segment` then masks down
    // to that boundary, and the "segment" it names is payload, not a header.
    // Reading `pages[0].block_size` there interprets the caller's own bytes as
    // page metadata: uninitialized memory in the abstract machine, and a
    // live-data misread in practice, since a non-zero byte would classify a
    // huge allocation as small and report a garbage size.
    if page_index > 0 {
        // SAFETY: `page_index` is in [1, PAGES_PER_SEGMENT), so `segment` is
        // the real header of the segment containing `ptr` and its page metadata
        // was initialized by `Segment::initialize`. `page_in_segment` projects
        // to the one page, so only its `block_size` is borrowed, not the whole
        // `pages` array, whose other headers other threads may be writing.
        let size = unsafe {
            (*mnemosyne_core::types::Page::page_in_segment(segment, page_index)).block_size
        }
        .as_usize();
        if size > 0 {
            return size;
        }
    }

    // Large/huge allocation: recover the size using `segment`'s mapping donor
    // to avoid a second registry lookup.
    // SAFETY: `page.block_size == 0` (or `page_index == 0`) identifies a
    // live large/huge allocation, and `segment` carries its full mapping provenance.
    unsafe { huge_allocation_size_with_donor(segment.cast(), ptr) }
}

/// Returns the usable byte size of a large/huge allocation from its metadata
/// slot, reusing an already-resolved mapping `donor`.
///
/// `Segment::requested_bytes` stores the requested payload size, not the allocator's
/// reservation. Large and huge mappings may include alignment or prefix slack,
/// so the actual usable span is the distance from `ptr` to the end of the
/// recorded raw mapping (`huge_mapping_suffix_from`), not the requested payload
/// length. This is the single authoritative size recovery shared by [`usable_size`]
/// and the free-profiling path.
///
/// # Safety
///
/// `ptr` must be a non-null user pointer from a live Mnemosyne *large/huge*
/// allocation inside a registered mapping, and `donor` must carry full mapping
/// provenance covering the metadata slot immediately before `ptr`.
#[inline]
pub(crate) unsafe fn huge_allocation_size_with_donor(donor: *mut u8, ptr: *mut u8) -> usize {
    // SAFETY: per the contract, `donor` covers the metadata slot before `ptr`.
    let segment = unsafe { mnemosyne_core::types::huge_back_pointer_with_donor(donor, ptr) };
    // SAFETY: the segment's raw mapping length is authoritative for large/huge
    // allocations because it includes any prefix or alignment slack in addition
    // to the requested payload size.
    unsafe { (*segment).huge_mapping_suffix_from(ptr) }
}

/// Returns a statistics snapshot for the current thread's allocator under
/// policy `P`.
///
/// `P` selects which allocator is reported, and is not decoration. ADR 0001
/// gives every `(backend, encryption mode)` pair its own `ThreadAllocator`
/// cache, so a process allocating through `HardenedPolicy` and a process
/// allocating through `StandardPolicy` have separate counters. Passing the
/// policy the caller actually allocates with is what makes the snapshot
/// describe their allocator rather than a neighbouring one (ADR 0008).
/// # Examples
///
/// ```
/// use mnemosyne_local::{thread_alloc, thread_allocator_stats, thread_free};
/// use mnemosyne_core::{StandardPolicy, policy::HardenedPolicy};
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
///
/// let before = thread_allocator_stats::<StandardPolicy, Backend>();
///
/// // SAFETY: allocated and freed once, under the policy named below.
/// let p = unsafe { thread_alloc::<StandardPolicy, Backend>(48, 8) };
/// assert!(!p.is_null());
///
/// let during = thread_allocator_stats::<StandardPolicy, Backend>();
/// assert_eq!(
///     during.current_thread_live_allocations,
///     before.current_thread_live_allocations + 1,
/// );
///
/// // `P` selects which allocator is reported. Each (backend, encryption mode)
/// // pair owns a separate cache, so asking under a policy you did not
/// // allocate with describes a different allocator — not this one.
/// let other = thread_allocator_stats::<HardenedPolicy, Backend>();
/// assert_eq!(other.current_thread_live_allocations, 0);
///
/// // SAFETY: `p` came from the allocation above and is freed exactly once.
/// unsafe { thread_free::<StandardPolicy, Backend>(p) };
/// ```
pub fn thread_allocator_stats<
    P: AllocPolicy + crate::selector_traits::PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
>() -> ThreadAllocatorStats {
    B::with_allocator_for_policy::<P, _>(|alloc| alloc.stats()).unwrap_or_else(|| {
        ThreadAllocatorStats {
            cross_thread_reclaimed_blocks: ThreadAllocator::<B>::cross_thread_reclaimed_blocks(),
            ..ThreadAllocatorStats::default()
        }
    })
}
