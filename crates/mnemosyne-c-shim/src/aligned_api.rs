use core::ffi::c_void;

use mnemosyne_backend::MemoryBackendWrapper;
use mnemosyne_core::StandardPolicy;
use mnemosyne_core::align::checked_align_up;
use mnemosyne_local::thread_alloc;

use crate::errno::{os_page_size, set_errno};
use crate::{EINVAL, ENOMEM};

/// C11/C17 `aligned_alloc`: allocates `size` bytes aligned to `alignment`.
///
/// Sets `errno = EINVAL` and returns `NULL` when `alignment` is zero or not a
/// power of two. Non-multiple sizes (`size % alignment != 0`) are accepted for
/// glibc/jemalloc/mimalloc/musl parity. Sets `errno = ENOMEM` and returns
/// `NULL` on allocation failure (including alignments above the 2 MiB segment
/// ceiling).
///
/// # Safety
///
/// `extern "C"` entry point; release with [`crate::free`].
// Not exported under `cfg(test)` or `cfg(fuzzing)` so test/fuzzer startup
// allocations are not interposed before the shim is ready.
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn aligned_alloc(alignment: usize, size: usize) -> *mut c_void {
    if alignment == 0 || !alignment.is_power_of_two() {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    }
    let request = if size == 0 { 1 } else { size };
    // SAFETY: alignment is a validated nonzero power of two; thread_alloc
    // returns null on failure (including alignments above the segment ceiling).
    let ptr = unsafe {
        thread_alloc::<StandardPolicy, MemoryBackendWrapper>(request, alignment).cast::<c_void>()
    };
    if ptr.is_null() {
        set_errno(ENOMEM);
    }
    ptr
}

/// Legacy glibc/BSD `memalign`: delegates to [`aligned_alloc`].
///
/// # Safety
///
/// Same contract as [`aligned_alloc`].
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn memalign(alignment: usize, size: usize) -> *mut c_void {
    // SAFETY: forwarded directly to `aligned_alloc`.
    unsafe { aligned_alloc(alignment, size) }
}

/// Legacy POSIX/glibc `valloc`: allocates `size` bytes aligned to the OS page size.
///
/// # Safety
///
/// `extern "C"` entry point; release with [`crate::free`].
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn valloc(size: usize) -> *mut c_void {
    // SAFETY: `os_page_size()` returns a nonzero power of two.
    unsafe { aligned_alloc(os_page_size(), size) }
}

/// Legacy glibc `pvalloc`: allocates `size` rounded up to a multiple of the OS
/// page size (minimum one page), aligned to the OS page size.
///
/// Sets `errno = ENOMEM` and returns `NULL` on rounding overflow or failure.
///
/// # Safety
///
/// `extern "C"` entry point; release with [`crate::free`].
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn pvalloc(size: usize) -> *mut c_void {
    let page = os_page_size();
    let Some(rounded) = checked_align_up(size.max(1), page) else {
        set_errno(ENOMEM);
        return core::ptr::null_mut();
    };
    // SAFETY: `page` is a nonzero power of two and `rounded` is non-zero.
    unsafe { aligned_alloc(page, rounded) }
}

/// POSIX `posix_memalign`: stores an `alignment`-aligned `size`-byte
/// allocation in `*memptr`.
///
/// Returns `0` on success, `EINVAL` when `alignment` is not a power of two
/// or is below `size_of::<*mut c_void>()`, or `ENOMEM` on allocation
/// failure. A valid power-of-two `alignment` above the 2 MiB segment size
/// is unsupportable and yields `ENOMEM`. `*memptr` is only written on success,
/// and `errno` is left unmodified per POSIX.
///
/// # Safety
///
/// `memptr` must be a valid, writable `*mut *mut c_void`.
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn posix_memalign(
    memptr: *mut *mut c_void,
    alignment: usize,
    size: usize,
) -> i32 {
    if memptr.is_null() {
        return EINVAL;
    }
    if alignment < core::mem::size_of::<*mut c_void>() || !alignment.is_power_of_two() {
        return EINVAL;
    }
    let request = if size == 0 { alignment } else { size };
    let _errno = crate::errno::ErrnoGuard::save();
    // SAFETY: alignment validated above; thread_alloc returns null on failure.
    let ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(request, alignment) };
    if ptr.is_null() {
        return ENOMEM;
    }
    // SAFETY: caller guarantees memptr is a writable slot.
    unsafe { *memptr = ptr.cast::<c_void>() };
    0
}
