//! Target-scoped `errno`, OS page-size query, and ADR 0012 ownership guard
//! helpers shared by the C ABI shim entry points.

use core::ffi::c_void;
use mnemosyne_core::constants::OS_PAGE_BYTES;
use mnemosyne_core::types::segment::registry::mapping_donor;

/// Sets the calling thread's C `errno` to `err` on targets that expose it.
#[inline]
pub(crate) fn set_errno(err: i32) {
    #[cfg(any(target_os = "linux", target_os = "hurd"))]
    {
        // SAFETY: `__errno_location` returns the calling thread's valid writable
        // `errno` slot on glibc/musl Linux and Hurd.
        unsafe { *libc::__errno_location() = err };
    }
    #[cfg(any(target_os = "android", target_os = "openbsd", target_os = "netbsd"))]
    {
        // SAFETY: `__errno` returns the calling thread's valid writable `errno`
        // slot on Android, OpenBSD, and NetBSD.
        unsafe { *libc::__errno() = err };
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "visionos",
        target_os = "freebsd",
        target_os = "dragonfly",
    ))]
    {
        // SAFETY: `__error` returns the calling thread's valid writable `errno`
        // slot on Apple and FreeBSD-derived targets.
        unsafe { *libc::__error() = err };
    }
    #[cfg(windows)]
    {
        unsafe extern "C" {
            fn _errno() -> *mut i32;
        }
        // SAFETY: MSVC CRT `_errno()` returns the calling thread's valid writable
        // `errno` slot.
        unsafe { *_errno() = err };
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "hurd",
        target_os = "android",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "visionos",
        target_os = "freebsd",
        target_os = "dragonfly",
        windows,
    )))]
    let _ = err;
}

/// Returns the runtime OS page size (falling back to [`OS_PAGE_BYTES`]).
#[inline]
pub(crate) fn os_page_size() -> usize {
    #[cfg(unix)]
    {
        // SAFETY: `_SC_PAGESIZE` is a valid `sysconf` selector with no pointer args.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(page)
            .ok()
            .filter(|&n| n > 0 && n.is_power_of_two())
            .unwrap_or(OS_PAGE_BYTES)
    }
    #[cfg(not(unix))]
    {
        OS_PAGE_BYTES
    }
}

/// Returns `true` when `ptr` is non-null and falls inside a live mapping
/// registered in the ADR 0012 chunk registry.
#[inline]
pub(crate) fn is_owned_ptr(ptr: *const c_void) -> bool {
    !ptr.is_null() && !mapping_donor(ptr.addr()).is_null()
}
