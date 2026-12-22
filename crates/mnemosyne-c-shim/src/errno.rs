//! `errno`, OS page-size and ADR 0012 ownership helpers for the C ABI shim
//! entry points; `errno` and the page size come from `mnemosyne_core::os`.

use core::ffi::c_void;
use mnemosyne_core::constants::OS_PAGE_BYTES;
use mnemosyne_core::types::segment::registry::is_registered_addr;

pub(crate) use mnemosyne_core::os::{ErrnoGuard, set_errno};

/// Returns the calling thread's C `errno` (or `0` on targets without one).
#[cfg(test)]
pub(crate) use mnemosyne_core::os::errno as get_errno;

/// Returns the OS page size, cached after the first query (falling back to
/// [`OS_PAGE_BYTES`]).
#[inline]
pub(crate) fn os_page_size() -> usize {
    mnemosyne_core::os::os_page_size().unwrap_or(OS_PAGE_BYTES)
}

/// Returns `true` when `ptr` is non-null and falls inside a live mapping
/// registered in the ADR 0012 chunk registry.
#[inline]
pub(crate) fn is_owned_ptr(ptr: *const c_void) -> bool {
    !ptr.is_null() && is_registered_addr(ptr.addr())
}
