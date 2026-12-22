//! The calling thread's C `errno` and the OS page size.
//!
//! One home for both so the backend, arena and C shim stop carrying their
//! own per-target copies. `errno` is reached through each C library's own
//! accessor; the page size is queried once and cached.

use core::ffi::c_int;
use core::sync::atomic::{AtomicUsize, Ordering};

/// The calling thread's `errno` slot, or null on targets without a C `errno`.
#[inline]
#[must_use]
pub fn errno_location() -> *mut c_int {
    // Each arm names the accessor the target's C library exports, as `libc`
    // declares it.
    #[cfg(any(
        target_os = "linux",
        target_os = "hurd",
        target_os = "dragonfly",
        target_os = "emscripten",
        target_os = "fuchsia",
        target_os = "redox",
    ))]
    // SAFETY: `__errno_location` returns the calling thread's valid, writable
    // `errno` slot.
    let slot = unsafe { libc::__errno_location() };
    #[cfg(any(
        target_os = "android",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "cygwin",
    ))]
    // SAFETY: `__errno` returns the calling thread's valid, writable `errno` slot.
    let slot = unsafe { libc::__errno() };
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "visionos",
        target_os = "freebsd",
    ))]
    // SAFETY: `__error` returns the calling thread's valid, writable `errno` slot.
    let slot = unsafe { libc::__error() };
    #[cfg(any(target_os = "solaris", target_os = "illumos"))]
    // SAFETY: `___errno` returns the calling thread's valid, writable `errno` slot.
    let slot = unsafe { libc::___errno() };
    #[cfg(target_os = "haiku")]
    // SAFETY: `_errnop` returns the calling thread's valid, writable `errno` slot.
    let slot = unsafe { libc::_errnop() };
    #[cfg(target_os = "nto")]
    // SAFETY: `__get_errno_ptr` returns the calling thread's valid, writable
    // `errno` slot.
    let slot = unsafe { libc::__get_errno_ptr() };
    #[cfg(windows)]
    let slot = {
        unsafe extern "C" {
            fn _errno() -> *mut c_int;
        }
        // SAFETY: the CRT's `_errno()` returns the calling thread's valid,
        // writable `errno` slot.
        unsafe { _errno() }
    };
    #[cfg(not(any(
        target_os = "linux",
        target_os = "hurd",
        target_os = "dragonfly",
        target_os = "emscripten",
        target_os = "fuchsia",
        target_os = "redox",
        target_os = "android",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "cygwin",
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "visionos",
        target_os = "freebsd",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "haiku",
        target_os = "nto",
        windows,
    )))]
    let slot = core::ptr::null_mut();
    slot
}

/// The calling thread's `errno`, or `0` on targets without one.
#[inline]
#[must_use]
pub fn errno() -> c_int {
    let ptr = errno_location();
    if ptr.is_null() {
        return 0;
    }
    // SAFETY: `errno_location` returns null or the calling thread's valid slot.
    unsafe { *ptr }
}

/// Sets the calling thread's `errno` where the target has one.
#[inline]
pub fn set_errno(value: c_int) {
    let ptr = errno_location();
    if !ptr.is_null() {
        // SAFETY: `errno_location` returns null or the calling thread's valid,
        // writable slot.
        unsafe { *ptr = value };
    }
}

/// Restores the calling thread's `errno` when dropped.
///
/// Holds the thread's fixed `errno` slot, so the drop does no second lookup;
/// the raw pointer keeps the guard `!Send + !Sync`. The slot is written back
/// only when the value changed.
#[derive(Debug)]
#[must_use = "errno is restored when the guard drops"]
pub struct ErrnoGuard {
    slot: *mut c_int,
    saved: c_int,
}

impl ErrnoGuard {
    /// Saves the calling thread's current `errno`.
    #[inline]
    pub fn save() -> Self {
        let slot = errno_location();
        // SAFETY: `errno_location` returns null or the calling thread's valid slot.
        let saved = if slot.is_null() { 0 } else { unsafe { *slot } };
        Self { slot, saved }
    }
}

impl Drop for ErrnoGuard {
    #[inline]
    fn drop(&mut self) {
        if self.slot.is_null() {
            return;
        }
        // SAFETY: `slot` is this thread's fixed `errno` slot and the guard
        // cannot leave the thread.
        unsafe {
            if *self.slot != self.saved {
                *self.slot = self.saved;
            }
        }
    }
}

/// `0` until the first query; `1` once the host reported no usable page size.
static PAGE_SIZE: AtomicUsize = AtomicUsize::new(0);
const PAGE_SIZE_UNKNOWN: usize = 1;

/// The OS virtual-memory page size in bytes, or `None` when the host does not
/// report a power of two.
///
/// Queried once per process (`sysconf(_SC_PAGESIZE)` on Unix, `GetSystemInfo`
/// on Windows) and cached; concurrent first calls may each query, and all
/// store the same value.
#[inline]
#[must_use]
pub fn os_page_size() -> Option<usize> {
    // Relaxed: the cached value is a plain number with no data published
    // through it; every query yields the same answer.
    let cached = PAGE_SIZE.load(Ordering::Relaxed);
    let page = if cached == 0 {
        let page = query_page_size()
            .filter(|n| n.is_power_of_two() && *n > PAGE_SIZE_UNKNOWN)
            .unwrap_or(PAGE_SIZE_UNKNOWN);
        PAGE_SIZE.store(page, Ordering::Relaxed);
        page
    } else {
        cached
    };
    (page != PAGE_SIZE_UNKNOWN).then_some(page)
}

#[cold]
fn query_page_size() -> Option<usize> {
    #[cfg(unix)]
    {
        // SAFETY: `_SC_PAGESIZE` is a valid `sysconf` selector with no pointer args.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(page).ok()
    }
    #[cfg(windows)]
    {
        use core::mem::MaybeUninit;
        use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

        let mut info = MaybeUninit::<SYSTEM_INFO>::uninit();
        // SAFETY: `GetSystemInfo` initializes the whole valid, writable `SYSTEM_INFO`.
        let info = unsafe {
            GetSystemInfo(info.as_mut_ptr());
            info.assume_init()
        };
        usize::try_from(info.dwPageSize).ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_size_is_cached_and_a_power_of_two() {
        let first = os_page_size();
        #[cfg(any(unix, windows))]
        {
            let page = first.expect("unix and windows report a page size");
            assert!(page.is_power_of_two() && page >= 4096);
        }
        assert_eq!(os_page_size(), first);
    }

    #[test]
    fn errno_guard_restores_the_saved_value() {
        if errno_location().is_null() {
            return;
        }
        set_errno(7);
        {
            let _guard = ErrnoGuard::save();
            set_errno(12);
            assert_eq!(errno(), 12);
        }
        assert_eq!(errno(), 7);
    }
}
