//! Core allocator types, constants, size classes, and synchronization primitives for Mnemosyne.

#![no_std]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(any(feature = "std", test))]
extern crate std;

pub mod abort;
pub mod align;
pub mod constants;
pub mod domain_budget;
pub mod kernel_budget;
pub mod loom_shim;
pub mod options;
pub mod os;
pub mod os_tls;
pub mod policy;
pub mod prng;
pub mod quantity;
pub mod route;
pub mod size_class;
pub mod sync;
pub mod tile_budget;
pub mod types;
pub mod validation;

pub use align::{Align, checked_align_up, checked_align_up_u64};
pub use constants::*;
pub use domain_budget::{
    AtomicDomainBudget, DomainBudgetCache, DomainBudgetPolicy, DomainPressure, MemoryDomainId,
};
pub use kernel_budget::{KernelResourceBudget, OccupancyLimits};
pub use options::ThpMode;
pub use policy::{
    AllocPolicy, HardenedPolicy, PolicyMarker, SecurePolicy, StandardPolicy, mitigations,
};
pub use quantity::{
    ActivationBytes, BlockBytes, DecommittedTailBytes, DomainCapacityBytes, FreedExtent,
    HardLimitBytes, HeadroomBytes, HugeMappingBytes, ReclaimedBytes, RequestedBytes,
    ReservationBytes, ReservedBytes, SampleInterval, SampleWeight, ScratchBytes, SoftLimitBytes,
    SramCapacityBytes, TileBytes, WeightBytes,
};
pub use route::{Route, SizeClass, medium_run_pages, route, route_parts, small_class_index};
pub use size_class::*;
pub use sync::*;
pub use tile_budget::{AcceleratorTileBudget, SramOccupancyLimits};
pub use types::*;
pub use validation::{is_valid_alloc_request, is_valid_layout_alloc_request};

/// Trait defining the contract for low-level virtual memory mapping backends.
///
/// # Safety
///
/// Implementors must uphold the virtual-memory invariants that allocators rely
/// on without further runtime checks:
///
/// - `allocate(size)` returns either null or the base of a unique, live,
///   read/write mapping of at least `size` bytes aligned to at least the system
///   page size, disjoint from all other live mappings.
/// - `deallocate(ptr, size)` returns `true` only when the OS confirmed the
///   release of the exact mapping returned by `allocate`.
/// - `page_reset`, `make_guard`, `decommit`, and `commit` do not invalidate
///   the surrounding virtual reservation, and return `true` only when the OS
///   confirmed the requested transition.
/// - `page_zero_reset` returns `true` only when subsequent reads from the reset
///   range are guaranteed to observe zero bytes until written again.
/// - `allocate_huge_os_pages` returns either null or the base of a unique,
///   read/write mapping backed by explicit large/huge OS pages of at least
///   `size` bytes, releasable via `deallocate(ptr, size)`.
/// - Capability constants (`SUPPORTS_PAGE_RESET`, `SUPPORTS_ZEROING_RESET`,
///   `DECOMMIT_ZEROES_ON_RECOMMIT`, `SUPPORTS_LARGE_OS_PAGES`,
///   `SUPPORTS_RESERVATION_ARENA`, `SUPPORTS_MAKE_GUARD`, `SUPPORTS_DECOMMIT`,
///   `ENABLE_CPU_CACHE`, `FRESH_MAPPINGS_ZEROED`) must not advertise unsupported
///   guarantees.
pub unsafe trait MemoryBackend: Send + Sync + 'static {
    /// Indicates whether the backend supports advisory page resetting.
    const SUPPORTS_PAGE_RESET: bool = false;

    /// Indicates whether [`Self::page_zero_reset`] is supported and guarantees
    /// zero-on-refault semantics (for example, Linux `MADV_DONTNEED`, never `MADV_FREE`).
    const SUPPORTS_ZEROING_RESET: bool = false;

    /// Indicates whether a [`Self::decommit`] followed by [`Self::commit`]
    /// guarantees zero-initialized pages (for example, Windows `MEM_DECOMMIT`/`MEM_COMMIT`).
    const DECOMMIT_ZEROES_ON_RECOMMIT: bool = false;

    /// Indicates whether explicit large/huge OS page mappings are supported via
    /// [`Self::allocate_huge_os_pages`].
    const SUPPORTS_LARGE_OS_PAGES: bool = false;

    /// Indicates whether multi-segment reservation arenas may carve 2 MiB
    /// segments from contiguous virtual-address reservations without per-segment
    /// 2x alignment slack.
    const SUPPORTS_RESERVATION_ARENA: bool = false;

    /// Indicates whether the backend supports page protection guard installation.
    const SUPPORTS_MAKE_GUARD: bool = false;

    /// Indicates whether the backend supports releasing memory commitment while keeping the reservation.
    const SUPPORTS_DECOMMIT: bool = false;

    /// Indicates whether the backend enables the lock-free per-CPU block cache.
    const ENABLE_CPU_CACHE: bool = false;

    /// Indicates whether fresh OS mappings returned by `allocate` /
    /// `allocate_unadvised` are guaranteed to be zero-initialized.
    ///
    /// When `true`, `alloc_zeroed` and `SecurePolicy::alloc` may skip eager
    /// `write_bytes(0)` on fresh mappings (never on pool cache hits), avoiding
    /// double-zeroing and eager page faulting.
    const FRESH_MAPPINGS_ZEROED: bool = false;

    /// Allocates page-aligned memory from the OS.
    ///
    /// # Safety
    ///
    /// The size must be greater than zero and page-aligned.
    unsafe fn allocate(size: usize) -> *mut u8;

    /// Allocates like [`allocate`](Self::allocate), without huge-page advice.
    ///
    /// `allocate` may advise the OS to back the whole mapping with huge pages.
    /// A caller that knows which part of the mapping it will fill maps it here
    /// and names that part through [`advise_huge_pages`](Self::advise_huge_pages),
    /// so a barely used huge page is not faulted in. The mapping is released
    /// through [`deallocate`](Self::deallocate) like any other.
    ///
    /// The default forwards to `allocate`, for backends that give no advice.
    ///
    /// # Safety
    ///
    /// As [`allocate`](Self::allocate).
    #[inline]
    unsafe fn allocate_unadvised(size: usize) -> *mut u8 {
        // SAFETY: forwarded; both methods share one contract.
        unsafe { Self::allocate(size) }
    }

    /// Advises the OS to back a mapped range with huge pages.
    ///
    /// Returns `true` when the advice was issued. It is a hint only: the
    /// mapping is valid whatever the OS makes of it, and contents never change.
    /// The default returns `false` for backends without such advice.
    ///
    /// # Safety
    ///
    /// `ptr` must be a system-page-aligned address, `size` a non-zero multiple
    /// of the system page size, and `[ptr, ptr + size)` must lie inside a
    /// single live allocation from this backend.
    #[expect(unused_variables)]
    unsafe fn advise_huge_pages(ptr: *mut u8, size: usize) -> bool {
        false
    }

    /// Releases page-aligned memory back to the OS.
    ///
    /// Returns `true` when the OS confirmed the release, `false` when the
    /// release call reported failure. Callers must defer telemetry that
    /// observes "unmapped bytes" to a `true` outcome to keep the
    /// `current_mapped_bytes` counter consistent with the live mapping set.
    /// Cleanup-path callers that have no recovery action available for a
    /// failed release must still bind the result with `let _released =` and
    /// document why the leaked mapping is unrecoverable in that context.
    ///
    /// # Safety
    ///
    /// The ptr must be valid and size must match the allocated size.
    #[must_use = "ignoring the release result drops the OS-failure signal; bind it to `_released` and document why no recovery is possible"]
    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool;

    /// Asks the OS to drop the physical backing of a mapped page range while
    /// keeping the virtual address range reserved and accessible.
    ///
    /// Returns `true` when the OS confirmed the reset, `false` when the
    /// backend either does not implement page-level reset, the call failed,
    /// or the platform's reset semantics are too lax for this allocator's
    /// purposes (for example, `MADV_FREE` on a backend that requires
    /// observable zeroing).
    ///
    /// The reset is *advisory at the address-space level* — the mapping
    /// remains readable and writable after the call. Subsequent reads may
    /// return zeroed pages (Linux `MADV_DONTNEED`, Windows
    /// `VirtualAlloc(MEM_RESET)` after touch) or the previous contents
    /// until the next write (macOS `MADV_FREE`). Callers must therefore
    /// treat the contents of the reset region as undefined.
    ///
    /// The default implementation returns `false` so a backend that has no
    /// equivalent operation (such as the CUDA unified memory backend)
    /// silently opts out without breaking the trait surface.
    ///
    /// # Safety
    ///
    /// `ptr` must be a system-page-aligned address inside an active mapping
    /// from this backend, `size` must be a non-zero multiple of the system
    /// page size, and `[ptr, ptr + size)` must lie entirely within a single
    /// allocation returned by `allocate`. After a successful reset the
    /// region may be re-faulted by the kernel; callers must not assume the
    /// previous bytes are still present.
    #[expect(unused_variables)]
    unsafe fn page_reset(ptr: *mut u8, size: usize) -> bool {
        false
    }

    /// Asks the OS to drop the physical backing of a mapped page range **and**
    /// guarantees subsequent reads observe zero bytes until written again
    /// (for example, Linux `madvise(MADV_DONTNEED)`, never `MADV_FREE`).
    ///
    /// Returns `true` only when the OS confirmed a zero-on-refault reset.
    ///
    /// # Safety
    ///
    /// Same requirements as [`Self::page_reset`].
    #[expect(unused_variables)]
    unsafe fn page_zero_reset(ptr: *mut u8, size: usize) -> bool {
        false
    }

    /// Maps explicit large/huge OS pages (for example, Linux `MAP_HUGETLB` or
    /// Windows `MEM_LARGE_PAGES`), returning null when unavailable or unprivileged
    /// so callers fall back gracefully to standard pages.
    ///
    /// When `prefer_1gib` is `true` and `size` is a multiple of 1 GiB, backends
    /// may attempt 1 GiB huge pages before falling back to 2 MiB huge pages.
    /// Returned mappings are released through [`Self::deallocate(ptr, size)`].
    ///
    /// # Safety
    ///
    /// `size` must be greater than zero and page-aligned.
    #[expect(unused_variables)]
    unsafe fn allocate_huge_os_pages(size: usize, prefer_1gib: bool) -> *mut u8 {
        core::ptr::null_mut()
    }

    /// Marks a page-aligned range as an inaccessible guard region.
    ///
    /// On Unix the implementation calls `mprotect(ptr, size, PROT_NONE)`;
    /// on Windows it calls `VirtualProtect(ptr, size, PAGE_NOACCESS, _)`.
    /// Either flavor leaves the address range mapped (so subsequent
    /// `deallocate` calls still cover it) but raises a fault on any read
    /// or write. The default implementation returns `false` so backends
    /// without an equivalent operation silently opt out.
    ///
    /// Callers should treat the guard as one-way: there is no
    /// corresponding "remove guard" operation in this trait. A backend
    /// that needs to reuse the range must release the entire mapping via
    /// `deallocate` and re-allocate.
    ///
    /// # Safety
    ///
    /// `ptr` must be a system-page-aligned address inside an active
    /// mapping from this backend, `size` must be a non-zero multiple of
    /// the system page size, and `[ptr, ptr + size)` must lie entirely
    /// within a single allocation returned by `allocate`. After a
    /// successful guard install, every read or write to the range raises
    /// the platform's protection fault — callers must ensure no live
    /// allocator data lives in the range.
    #[expect(unused_variables)]
    unsafe fn make_guard(ptr: *mut u8, size: usize) -> bool {
        false
    }

    /// Releases the commit charge / physical backing of a page-aligned range
    /// while keeping the surrounding reservation intact, so the range can still
    /// be covered by the eventual `deallocate` of the base allocation.
    ///
    /// This differs from `page_reset`: `page_reset` keeps the range committed
    /// (Windows `MEM_RESET` only discards contents; the pages still count
    /// against the commit limit), whereas `decommit` actually releases the
    /// commitment — Windows `VirtualFree(MEM_DECOMMIT)` drops the commit charge,
    /// and Unix `madvise(MADV_DONTNEED)` drops the resident pages. It is used to
    /// return the alignment slack that aligned segment/huge mappings reserve but
    /// never touch (on Windows that slack is eagerly committed and would
    /// otherwise hold ~`SEGMENT_ALIGN` of commit charge per mapping).
    ///
    /// The default implementation returns `false` so backends without an
    /// equivalent operation silently opt out.
    ///
    /// # Safety
    ///
    /// `ptr` must be a system-page-aligned address inside an active mapping from
    /// this backend, `size` must be a non-zero multiple of the system page size,
    /// and `[ptr, ptr + size)` must lie entirely within a single allocation
    /// returned by `allocate` **and** must hold no live allocator data — after a
    /// successful decommit the range faults on access until re-committed or
    /// released.
    #[expect(unused_variables)]
    unsafe fn decommit(ptr: *mut u8, size: usize) -> bool {
        false
    }

    /// Re-commits a previously decommitted page range so it is writable again.
    ///
    /// Backends whose `decommit` revokes page accessibility (such as Windows
    /// `VirtualFree(MEM_DECOMMIT)`) must override this to re-commit the range.
    /// Backends without decommit support return `true` by default; Unix
    /// `madvise`-based backends keep pages accessible and override this to
    /// return `true` with no syscall.
    ///
    /// # Safety
    ///
    /// `ptr`/`size` must describe a subrange of a live mapping previously
    /// returned by `Self::allocate`.
    unsafe fn commit(_ptr: *mut u8, _size: usize) -> bool {
        !Self::SUPPORTS_DECOMMIT
    }
}
