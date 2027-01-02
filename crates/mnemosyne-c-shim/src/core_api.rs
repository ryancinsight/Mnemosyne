use core::ffi::c_void;

use mnemosyne_backend::MemoryBackendWrapper;
use mnemosyne_core::StandardPolicy;
use mnemosyne_local::internal::{thread_free_with_donor, usable_size_with_donor};
use mnemosyne_local::{thread_alloc, thread_alloc_layout_zeroed, try_usable_size_checked};

use crate::errno::{checked_owned_donor, set_errno};
use crate::{EINVAL, ENOMEM, MALLOC_ALIGN};

/// Allocates `size` bytes aligned to at least `MALLOC_ALIGN`.
///
/// Returns `NULL` and sets `errno = ENOMEM` on failure. A zero-size request
/// allocates a minimum 1-byte block so the returned pointer is unique and
/// freeable, matching the common glibc/jemalloc behavior (the C standard
/// permits either a null or a unique pointer for `malloc(0)`; a unique pointer
/// avoids surprising callers that treat null as failure).
///
/// # Safety
///
/// This is an `extern "C"` entry point. The returned pointer must be
/// released with [`free`].
// Not exported under `cfg(test)` or `cfg(fuzzing)`: on ELF targets a
// `no_mangle` definition of a libc allocator symbol interposes process-wide,
// so the test harness's — or libFuzzer's — own startup allocations would route
// here before the shim is ready and the binary dies before listing tests (or
// printing the fuzzer banner). Tests and the fuzz target call these by Rust
// path, so suppressing only the C symbol costs no coverage.
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    let request = if size == 0 { 1 } else { size };
    // SAFETY: MALLOC_ALIGN is a nonzero power of two; thread_alloc validates
    // the request and returns null on failure.
    let ptr = unsafe {
        thread_alloc::<StandardPolicy, MemoryBackendWrapper>(request, MALLOC_ALIGN).cast::<c_void>()
    };
    if ptr.is_null() {
        set_errno(ENOMEM);
    }
    ptr
}

/// Releases a block previously returned by this shim.
///
/// A null pointer is ignored, matching `free(NULL)` semantics. When `ptr` does
/// not lie inside a registered Mnemosyne mapping (for instance, a foreign
/// pointer created before `LD_PRELOAD` or by an un-interposed allocator), the
/// call returns without touching metadata instead of invoking UB.
///
/// # Safety
///
/// `ptr` must be null, a live pointer returned by this shim and not yet freed,
/// or a foreign pointer ignored by the ADR 0012 ownership guard.
// Not exported under `cfg(test)` or `cfg(fuzzing)`: on ELF targets a
// `no_mangle` definition of a libc allocator symbol interposes process-wide,
// so the test harness's — or libFuzzer's — own startup allocations would route
// here before the shim is ready and the binary dies before listing tests (or
// printing the fuzzer banner). Tests and the fuzz target call these by Rust
// path, so suppressing only the C symbol costs no coverage.
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn free(ptr: *mut c_void) {
    let donor = checked_owned_donor(ptr);
    if donor.is_null() {
        return;
    }
    // POSIX.1-2024: `free` leaves `errno` unchanged. The backend keeps it
    // (#416), but `free` also runs a registered profiler free hook, which is
    // program code, and can wait on the profiler's sample lock, whose futex
    // wait sets `errno` when contended; neither promises to keep it.
    let _errno = crate::errno::ErrnoGuard::save();
    // SAFETY: `checked_owned_donor` confirmed `ptr` falls inside a live
    // registered Mnemosyne mapping and returned its full-provenance donor; the
    // caller guarantees `ptr` has not yet been freed.
    unsafe {
        thread_free_with_donor::<StandardPolicy, MemoryBackendWrapper>(ptr.cast::<u8>(), donor);
    }
}

/// C23 `free_sized`: delegates to [`free`].
///
/// # Safety
///
/// Same contract as [`free`].
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn free_sized(ptr: *mut c_void, _size: usize) {
    // SAFETY: delegated directly to `free`.
    unsafe { free(ptr) };
}

/// C23 `free_aligned_sized`: delegates to [`free`].
///
/// # Safety
///
/// Same contract as [`free`].
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn free_aligned_sized(ptr: *mut c_void, _alignment: usize, _size: usize) {
    // SAFETY: delegated directly to `free`.
    unsafe { free(ptr) };
}

/// Allocates `nmemb * size` zero-initialized bytes.
///
/// Returns `NULL` and sets `errno = ENOMEM` on multiplication overflow or
/// allocation failure.
///
/// # Safety
///
/// `extern "C"` entry point; release with [`free`].
// Not exported under `cfg(test)` or `cfg(fuzzing)`: on ELF targets a
// `no_mangle` definition of a libc allocator symbol interposes process-wide,
// so the test harness's — or libFuzzer's — own startup allocations would route
// here before the shim is ready and the binary dies before listing tests (or
// printing the fuzzer banner). Tests and the fuzz target call these by Rust
// path, so suppressing only the C symbol costs no coverage.
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn calloc(nmemb: usize, size: usize) -> *mut c_void {
    let Some(total) = nmemb.checked_mul(size) else {
        set_errno(ENOMEM);
        return core::ptr::null_mut();
    };
    let request = if total == 0 { 1 } else { total };
    if core::alloc::Layout::from_size_align(request, MALLOC_ALIGN).is_err() {
        set_errno(ENOMEM);
        return core::ptr::null_mut();
    }
    // SAFETY: `request` and `MALLOC_ALIGN` form a valid `Layout` (checked
    // above); `thread_alloc_layout_zeroed` skips redundant zeroing on fresh
    // OS-zeroed mappings while zeroing small blocks and recycled huge segments.
    let ptr = unsafe {
        thread_alloc_layout_zeroed::<StandardPolicy, MemoryBackendWrapper>(request, MALLOC_ALIGN)
    };
    if ptr.is_null() {
        set_errno(ENOMEM);
        return core::ptr::null_mut();
    }
    ptr.cast::<c_void>()
}

/// Resizes the allocation at `ptr` to `new_size` bytes.
///
/// - `realloc(NULL, n)` behaves as `malloc(n)`.
/// - Foreign (unregistered) pointers fail cleanly with `NULL` and `errno = EINVAL`.
/// - `realloc(p, 0)` frees `p` and returns `NULL`.
/// - Otherwise returns `ptr` unchanged when the new size still fits the
///   current usable size, or allocates a new block, copies
///   `min(usable_size(ptr), new_size)` bytes, frees the old block, and
///   returns the new pointer (leaving `ptr` intact and `errno = ENOMEM` on
///   failure).
///
/// # Safety
///
/// `ptr` must be null or a live pointer from this shim; release the
/// result with [`free`].
// Not exported under `cfg(test)` or `cfg(fuzzing)`: on ELF targets a
// `no_mangle` definition of a libc allocator symbol interposes process-wide,
// so the test harness's — or libFuzzer's — own startup allocations would route
// here before the shim is ready and the binary dies before listing tests (or
// printing the fuzzer banner). Tests and the fuzz target call these by Rust
// path, so suppressing only the C symbol costs no coverage.
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn realloc(ptr: *mut c_void, new_size: usize) -> *mut c_void {
    if ptr.is_null() {
        // SAFETY: `malloc` accepts all sizes including 0.
        return unsafe { malloc(new_size) };
    }
    let donor = checked_owned_donor(ptr);
    if donor.is_null() {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    }
    if new_size == 0 {
        let _errno = crate::errno::ErrnoGuard::save();
        // SAFETY: `checked_owned_donor` confirmed `ptr` falls inside a live
        // registered mapping and returned its full-provenance donor.
        unsafe {
            thread_free_with_donor::<StandardPolicy, MemoryBackendWrapper>(ptr.cast::<u8>(), donor);
        }
        return core::ptr::null_mut();
    }

    // SAFETY: `checked_owned_donor` confirmed `ptr` falls inside a live
    // registered mapping and returned its full-provenance donor.
    let current_usable = unsafe { usable_size_with_donor(ptr.cast::<u8>(), donor) };
    if new_size <= current_usable {
        // The existing block already satisfies the request.
        return ptr;
    }

    // SAFETY: `malloc` sets `errno = ENOMEM` on failure.
    let new_ptr = unsafe { malloc(new_size) };
    if !new_ptr.is_null() {
        // C semantics: preserve the lesser of the old usable region and the
        // new size. The `new_size <= current_usable` case already returned
        // above, so here `new_size > current_usable` and
        // `min(current_usable, new_size)` is exactly `current_usable` — copy
        // the whole old usable region (a C caller may have written all of it).
        let copy_len = current_usable;
        // SAFETY: both pointers are valid for `copy_len` bytes and do not
        // overlap (malloc returned a fresh block); `donor` remains live until
        // the old block is released below.
        unsafe {
            core::ptr::copy_nonoverlapping(
                ptr.cast_const().cast::<u8>(),
                new_ptr.cast::<u8>(),
                copy_len,
            );
            let _errno = crate::errno::ErrnoGuard::save();
            thread_free_with_donor::<StandardPolicy, MemoryBackendWrapper>(ptr.cast::<u8>(), donor);
        }
    }
    new_ptr
}

/// BSD/POSIX/glibc `reallocarray`: overflow-checked `realloc(ptr, nmemb * size)`.
///
/// Sets `errno = ENOMEM` and returns `NULL` (leaving `ptr` untouched) when
/// `nmemb * size` overflows.
///
/// # Safety
///
/// Same contract as [`realloc`].
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn reallocarray(ptr: *mut c_void, nmemb: usize, size: usize) -> *mut c_void {
    let Some(total) = nmemb.checked_mul(size) else {
        set_errno(ENOMEM);
        return core::ptr::null_mut();
    };
    // SAFETY: forwarded directly to `realloc`.
    unsafe { realloc(ptr, total) }
}

/// Returns the number of usable bytes in the allocation at `ptr`.
///
/// Mirrors glibc/jemalloc `malloc_usable_size`. Returns `0` for null or
/// unregistered foreign pointers.
///
/// # Safety
///
/// `ptr` must be null, a live pointer from this shim, or a foreign pointer
/// ignored by the ADR 0012 ownership guard.
// Not exported under `cfg(test)` or `cfg(fuzzing)`: on ELF targets a
// `no_mangle` definition of a libc allocator symbol interposes process-wide,
// so the test harness's — or libFuzzer's — own startup allocations would route
// here before the shim is ready and the binary dies before listing tests (or
// printing the fuzzer banner). Tests and the fuzz target call these by Rust
// path, so suppressing only the C symbol costs no coverage.
#[cfg_attr(not(any(test, fuzzing)), unsafe(no_mangle))]
pub unsafe extern "C" fn malloc_usable_size(ptr: *mut c_void) -> usize {
    // SAFETY: `try_usable_size_checked` uses `mapping_donor_checked` (`Acquire`
    // plus bounds check) and returns `None` for null, unregistered, or
    // trailing-slack pointers.
    unsafe { try_usable_size_checked(ptr.cast::<u8>()).unwrap_or(0) }
}
