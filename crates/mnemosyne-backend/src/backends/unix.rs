//! Unix mmap/munmap memory backend.

#[cfg(all(target_os = "linux", not(miri)))]
use core::ffi::c_int;
use core::ffi::c_void;
#[cfg(all(target_os = "linux", not(miri)))]
use mnemosyne_core::constants::SEGMENT_SIZE;

// Every protection, mapping and advice constant, the `off_t` width and the
// syscall signatures come from `libc`, which tracks each target's ABI
// (MAP_ANON is 0x20 on most Linux targets, 0x800 on MIPS, 0x1000 on the
// BSDs and Apple, and different again on Solaris, AIX, Haiku, Hurd, QNX and
// VxWorks). A hand-written table here drifted from those values before.
use libc::{MAP_ANON, MAP_FAILED, MAP_PRIVATE, PROT_NONE, PROT_READ, PROT_WRITE};
use libc::{mmap, mprotect, munmap};

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "freebsd"),
    not(miri)
))]
use libc::madvise;
#[cfg(all(target_os = "linux", not(miri)))]
use libc::{EINVAL, MADV_DONTNEED, MADV_HUGEPAGE, MAP_HUGETLB};

#[cfg(all(target_os = "linux", not(miri)))]
const MAP_HUGE_2MB: c_int = 21 << 26;
#[cfg(all(target_os = "linux", not(miri)))]
const MAP_HUGE_1GB: c_int = 30 << 26;
#[cfg(all(target_os = "linux", not(miri)))]
const HUGE_PAGE_1GB_BYTES: usize = 1 << 30;

/// `MADV_FREE` (Linux 4.5+, macOS and FreeBSD): the kernel may reclaim the
/// pages lazily and a later read may see the old contents or zeros. On
/// Linux it avoids the TLB-shootdown IPI that `MADV_DONTNEED` triggers.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "freebsd"),
    not(miri)
))]
use libc::MADV_FREE;

/// Cache of whether the running kernel supports `MADV_FREE` (kernel ≥ 4.5).
///
/// Initialised lazily on the first `decommit` call. `2` = uninitialised,
/// `1` = supported, `0` = not supported (fall back to `MADV_DONTNEED`).
#[cfg(all(target_os = "linux", not(miri)))]
static MADV_FREE_SUPPORTED: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(2);

#[cfg(all(target_os = "linux", not(miri)))]
#[inline]
fn is_permanent_madv_free_rejection(err: c_int) -> bool {
    err == EINVAL
}

/// Attempts a Linux `MADV_FREE` purge, lazily caching kernel support.
///
/// Only caches `MADV_FREE_SUPPORTED = 0` on permanent rejection (`EINVAL`), so
/// transient errors such as `EAGAIN`/`ENOMEM` fall back to `MADV_DONTNEED` for
/// this call without permanently disabling `MADV_FREE`. Callers on the
/// `decommit` path record `size` via `record_purge_only` on `true`; callers on
/// `page_reset` must not, preserving `purged_bytes <= decommit_bytes`.
///
/// Reads and replaces `errno`; both callers hold an `ErrnoGuard` across it.
///
/// # Safety
///
/// Same contract as `page_reset`: `ptr` is page-aligned inside an active
/// mapping and `size` is a non-zero multiple of the system page size.
#[cfg(all(target_os = "linux", not(miri)))]
unsafe fn try_linux_madv_free(ptr: *mut u8, size: usize) -> bool {
    use core::sync::atomic::Ordering;
    let cached = MADV_FREE_SUPPORTED.load(Ordering::Relaxed);
    if cached == 0 {
        return false;
    }
    // SAFETY: caller guarantees `ptr`/`size` describe a page-aligned range
    // inside an active mapping; `madvise` never invalidates it.
    let res = unsafe { madvise(ptr.cast::<c_void>(), size, MADV_FREE) };
    if res == 0 {
        if cached == 2 {
            MADV_FREE_SUPPORTED.store(1, Ordering::Relaxed);
        }
        return true;
    }
    let err = mnemosyne_core::os::errno();
    if is_permanent_madv_free_rejection(err) {
        MADV_FREE_SUPPORTED.store(0, Ordering::Relaxed);
    }
    false
}

/// Issues a Linux `MADV_HUGEPAGE` hint for a segment-sized range of a mapping
/// and reports whether it was issued. The advice is purely advisory: kernels without THP support or
/// userspace-disabled-THP simply ignore it, so a failure return is dropped
/// silently and does not affect mapping validity.
///
/// On non-Linux Unix targets the hint is a no-op because the same advice
/// constant does not exist or has different semantics.
///
/// # Safety
///
/// `ptr` must be system-page-aligned and `[ptr, ptr + length)` must lie inside
/// one live mapping.
#[inline]
unsafe fn hint_hugepage(ptr: *mut u8, length: usize) -> bool {
    // Miri only emulates MADV_NORMAL/RANDOM/SEQUENTIAL/WILLNEED, not
    // MADV_HUGEPAGE ("unsupported operation"). This hint is best-effort and
    // already discards its result on real Linux, so skipping the actual
    // syscall under Miri changes no observable behavior — real runs are
    // unaffected since `cfg(miri)` never holds outside `cargo miri`.
    #[cfg(all(target_os = "linux", not(miri)))]
    {
        if length >= SEGMENT_SIZE
            && mnemosyne_core::options::load_allow_thp() != mnemosyne_core::ThpMode::Never
            && mnemosyne_core::options::ENABLE_HUGEPAGE_HINT
                .load(core::sync::atomic::Ordering::Relaxed)
        {
            let _errno = mnemosyne_core::os::ErrnoGuard::save();
            // SAFETY: caller guarantees the mapping covers `length` bytes; madvise
            // is advisory and never invalidates the mapping on failure.
            let _ = unsafe { madvise(ptr as *mut c_void, length, MADV_HUGEPAGE) };
            // The advice discards its result, so this counter is the only
            // observable the hint has, and the only thing a test can assert
            // the decision by.
            crate::recorders::record_hugepage_hint();
            return true;
        }
    }
    #[cfg(not(all(target_os = "linux", not(miri))))]
    {
        // Reference the arguments so the function signature stays stable
        // across Unix targets without a dead-argument warning.
        let _ = ptr;
        let _ = length;
    }
    false
}

/// Unix virtual memory backend using `mmap`/`munmap`.
///
/// Named for its role, not its OS: this module is compiled only under
/// `target_family = "unix"`, so `DefaultBackend` is the Unix backend on this
/// target and the `backends` module re-exports it without an alias.
pub struct DefaultBackend;

impl DefaultBackend {
    /// Map anonymous private pages, without any huge-page advice.
    ///
    /// # Safety
    ///
    /// The size must be nonzero and a multiple of the system page size.
    pub(crate) unsafe fn map_pages(size: usize) -> *mut u8 {
        // SAFETY: Raw system call to mmap to establish a private anonymous page mapping.
        // Size must be page-aligned and non-zero.
        let ptr = unsafe {
            mmap(
                core::ptr::null_mut(),
                size,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            )
        };
        if ptr == MAP_FAILED {
            return core::ptr::null_mut();
        }
        ptr as *mut u8
    }
}

// SAFETY: backed by POSIX mmap/munmap/madvise/mprotect; successful allocations
// return unique page-aligned anonymous private mappings, deallocate returns
// true only on munmap == 0, and advisory/guard ops keep the mapping reserved.
unsafe impl mnemosyne_core::MemoryBackend for DefaultBackend {
    const SUPPORTS_PAGE_RESET: bool = cfg!(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd"
    ));
    const SUPPORTS_ZEROING_RESET: bool = cfg!(all(target_os = "linux", not(miri)));
    const SUPPORTS_LARGE_OS_PAGES: bool = cfg!(all(target_os = "linux", not(miri)));
    const SUPPORTS_RESERVATION_ARENA: bool = !cfg!(miri);
    const SUPPORTS_MAKE_GUARD: bool = true;
    const SUPPORTS_DECOMMIT: bool = cfg!(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd"
    ));
    const FRESH_MAPPINGS_ZEROED: bool = !cfg!(miri);

    /// Allocates virtual memory pages of the given size.
    ///
    /// # Safety
    ///
    /// The size must be a multiple of the system page size (usually 4KB).
    unsafe fn allocate(size: usize) -> *mut u8 {
        // SAFETY: the caller supplies a nonzero, page-aligned length.
        let ptr = unsafe { Self::map_pages(size) };
        if !ptr.is_null() {
            // SAFETY: ptr is a valid mapping of `size` bytes. The hint is
            // advisory and may be ignored without affecting the mapping.
            let _hinted = unsafe { hint_hugepage(ptr, size) };
        }
        ptr
    }

    /// Maps explicit `MAP_HUGETLB` pages on Linux (trying 1 GiB when requested
    /// and aligned, then 2 MiB, then default `MAP_HUGETLB`), returning null on
    /// unavailability or non-Linux targets.
    ///
    /// # Safety
    ///
    /// `size` must be greater than zero and page-aligned.
    unsafe fn allocate_huge_os_pages(size: usize, prefer_1gib: bool) -> *mut u8 {
        #[cfg(all(target_os = "linux", not(miri)))]
        {
            if size == 0 {
                return core::ptr::null_mut();
            }
            let _errno = mnemosyne_core::os::ErrnoGuard::save();
            let try_map = |extra_flags: c_int| -> *mut u8 {
                // SAFETY: anonymous private `MAP_HUGETLB` mapping; `MAP_FAILED`
                // is converted to null below.
                let ptr = unsafe {
                    mmap(
                        core::ptr::null_mut(),
                        size,
                        PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANON | MAP_HUGETLB | extra_flags,
                        -1,
                        0,
                    )
                };
                if ptr == MAP_FAILED {
                    core::ptr::null_mut()
                } else {
                    ptr.cast::<u8>()
                }
            };
            if prefer_1gib
                && size >= HUGE_PAGE_1GB_BYTES
                && size.is_multiple_of(HUGE_PAGE_1GB_BYTES)
            {
                let ptr = try_map(MAP_HUGE_1GB);
                if !ptr.is_null() {
                    return ptr;
                }
            }
            if size >= SEGMENT_SIZE && size.is_multiple_of(SEGMENT_SIZE) {
                let ptr = try_map(MAP_HUGE_2MB);
                if !ptr.is_null() {
                    return ptr;
                }
            }
            core::ptr::null_mut()
        }
        #[cfg(not(all(target_os = "linux", not(miri))))]
        {
            let _ = size;
            let _ = prefer_1gib;
            core::ptr::null_mut()
        }
    }

    /// Maps pages of the given size without `MADV_HUGEPAGE`.
    ///
    /// # Safety
    ///
    /// As `allocate`.
    unsafe fn allocate_unadvised(size: usize) -> *mut u8 {
        // SAFETY: the caller supplies a nonzero, page-aligned length.
        unsafe { Self::map_pages(size) }
    }

    /// Issues `MADV_HUGEPAGE` for a range of at least `SEGMENT_SIZE` on Linux,
    /// subject to the `enable_hugepage_hint` option.
    ///
    /// # Safety
    ///
    /// `[ptr, ptr + size)` must be a page-aligned range of one live mapping.
    unsafe fn advise_huge_pages(ptr: *mut u8, size: usize) -> bool {
        // SAFETY: forwarded; `madvise` never invalidates or alters the range.
        unsafe { hint_hugepage(ptr, size) }
    }

    /// Releases virtual memory pages previously allocated with `allocate`.
    ///
    /// # Safety
    ///
    /// The `ptr` must be the exact base address returned by `allocate` and
    /// cannot be used after release.
    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        if ptr.is_null() {
            return false;
        }
        let _errno = mnemosyne_core::os::ErrnoGuard::save();
        // SAFETY: Raw system call to munmap. The ptr must point to a valid mapped region
        // of the specified size.
        let res = unsafe { munmap(ptr as *mut c_void, size) };
        debug_assert_eq!(res, 0, "munmap failed");
        res == 0
    }

    /// Drops the physical backing of the addressed range while keeping the
    /// virtual mapping valid. Uses `MADV_DONTNEED` on Linux (subsequent
    /// reads return zero) and `MADV_FREE` on macOS/FreeBSD.
    ///
    /// # THP-aware behaviour
    ///
    /// On Linux, calling `MADV_DONTNEED` on a sub-2MB range inside a 2MB-aligned
    /// region forces the kernel to split a Transparent Huge Page (THP), incurring
    /// significant TLB overhead on multi-core systems.  When THP is enabled,
    /// ranges smaller than `effective_minimal_purge_size()` or not aligned to
    /// `SEGMENT_SIZE` prefer `MADV_FREE` to avoid splitting the THP.
    unsafe fn page_reset(ptr: *mut u8, size: usize) -> bool {
        if ptr.is_null() || size == 0 {
            return false;
        }
        // Miri only emulates MADV_NORMAL/RANDOM/SEQUENTIAL/WILLNEED, not
        // MADV_DONTNEED/MADV_FREE ("unsupported operation"). Route Miri
        // through the same `false` fallback already used for genuinely
        // unsupported Unix targets below — callers already treat `false` as
        // "the OS-level optimization is unavailable here", which is exactly
        // Miri's situation for this syscall.
        #[cfg(all(target_os = "linux", not(miri)))]
        {
            let _errno = mnemosyne_core::os::ErrnoGuard::save();
            let allow_thp = mnemosyne_core::options::load_allow_thp();
            let min_purge = mnemosyne_core::options::effective_minimal_purge_size();
            let prefer_lazy = allow_thp != mnemosyne_core::ThpMode::Never
                && (size < min_purge || !ptr.addr().is_multiple_of(SEGMENT_SIZE));
            // SAFETY: caller guarantees `ptr` is page-aligned inside an
            // active mapping and `size` is a non-zero multiple of the
            // system page size.
            if prefer_lazy && unsafe { try_linux_madv_free(ptr, size) } {
                return true;
            }
            // SAFETY: caller guarantees `ptr` is page-aligned inside an
            // active mapping and `size` is a non-zero multiple of the
            // system page size; madvise never invalidates the mapping.
            unsafe { madvise(ptr.cast::<c_void>(), size, MADV_DONTNEED) == 0 }
        }
        #[cfg(all(any(target_os = "macos", target_os = "freebsd"), not(miri)))]
        {
            let _errno = mnemosyne_core::os::ErrnoGuard::save();
            // SAFETY: same contract as the Linux branch; macOS/FreeBSD
            // MADV_FREE has identical "do not invalidate the mapping"
            // semantics.
            let res = unsafe { madvise(ptr as *mut c_void, size, MADV_FREE) };
            res == 0
        }
        #[cfg(any(
            miri,
            not(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))
        ))]
        {
            let _ = ptr;
            let _ = size;
            false
        }
    }

    /// Drops the physical backing with guaranteed zero-on-refault semantics via
    /// Linux `madvise(MADV_DONTNEED)`. Never uses `MADV_FREE`.
    unsafe fn page_zero_reset(ptr: *mut u8, size: usize) -> bool {
        if ptr.is_null() || size == 0 {
            return false;
        }
        #[cfg(all(target_os = "linux", not(miri)))]
        {
            let _errno = mnemosyne_core::os::ErrnoGuard::save();
            // SAFETY: caller guarantees `ptr` is page-aligned inside an active
            // mapping and `size` is a non-zero multiple of the OS page size.
            unsafe { madvise(ptr.cast::<c_void>(), size, MADV_DONTNEED) == 0 }
        }
        #[cfg(not(all(target_os = "linux", not(miri))))]
        {
            let _ = ptr;
            let _ = size;
            false
        }
    }

    /// Installs a `PROT_NONE` guard region via `mprotect`. Every Unix
    /// target implements `mprotect`, so the impl applies uniformly.
    /// Returns `true` when the kernel confirmed the protection change.
    unsafe fn make_guard(ptr: *mut u8, size: usize) -> bool {
        if ptr.is_null() || size == 0 {
            return false;
        }
        let _errno = mnemosyne_core::os::ErrnoGuard::save();
        // SAFETY: caller guarantees `ptr` is page-aligned inside an active
        // mapping and `size` is a non-zero multiple of the system page
        // size. `mprotect` does not invalidate the mapping; it only
        // changes access permissions.
        let res = unsafe { mprotect(ptr as *mut c_void, size, PROT_NONE) };
        res == 0
    }

    /// Releases the resident physical pages of the addressed range while
    /// keeping the mapping, so the base `munmap` on release still covers it.
    ///
    /// On Unix there is no separate commit charge (anonymous mappings are
    /// lazily backed under overcommit), so decommitting untouched alignment
    /// slack is largely a no-op; this still drops any resident pages via
    /// `MADV_DONTNEED` (Linux) / `MADV_FREE` (macOS/FreeBSD), matching the
    /// `page_reset` mechanism. Other Unix targets fall back to `false`.
    ///
    /// # Safety
    ///
    /// Same contract as `page_reset`: `ptr` page-aligned inside an active
    /// mapping, `size` a non-zero multiple of the page size, range holding no
    /// live data.
    unsafe fn decommit(ptr: *mut u8, size: usize) -> bool {
        if ptr.is_null() || size == 0 {
            return false;
        }
        // See `page_reset`: Miri doesn't emulate MADV_DONTNEED/MADV_FREE,
        // so it takes the same "unsupported target" `false` fallback.
        #[cfg(all(target_os = "linux", not(miri)))]
        {
            let _errno = mnemosyne_core::os::ErrnoGuard::save();
            // Prefer MADV_FREE (kernel >= 4.5) to avoid IPI broadcast storms;
            // fall back to MADV_DONTNEED when unavailable or rejected.
            // SAFETY: see `page_reset`; madvise never invalidates the mapping.
            if unsafe { try_linux_madv_free(ptr, size) } {
                crate::recorders::record_purge_only(size);
                return true;
            }
            // SAFETY: see `page_reset`.
            unsafe { madvise(ptr.cast::<c_void>(), size, MADV_DONTNEED) == 0 }
        }
        #[cfg(all(any(target_os = "macos", target_os = "freebsd"), not(miri)))]
        {
            let _errno = mnemosyne_core::os::ErrnoGuard::save();
            // SAFETY: see `page_reset`.
            let res = unsafe { madvise(ptr as *mut c_void, size, MADV_FREE) };
            res == 0
        }
        #[cfg(any(
            miri,
            not(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))
        ))]
        {
            let _ = ptr;
            let _ = size;
            false
        }
    }

    /// Unix `madvise`-based decommit keeps the mapping accessible and lazily
    /// zero-faults on access, so re-committing requires no syscall.
    ///
    /// # Safety
    ///
    /// `ptr`/`size` must describe a subrange of a live mapping previously
    /// returned by `allocate`.
    unsafe fn commit(ptr: *mut u8, size: usize) -> bool {
        !ptr.is_null() && size > 0
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "unix_tests.rs"]
mod tests;
