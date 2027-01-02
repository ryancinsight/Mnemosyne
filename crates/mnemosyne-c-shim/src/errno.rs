//! `errno`, OS page-size and ADR 0012 ownership helpers for the C ABI shim
//! entry points; `errno` and the page size come from `mnemosyne_core::os`.

use core::ffi::c_void;
use mnemosyne_core::constants::OS_PAGE_BYTES;
use mnemosyne_core::types::segment::registry::mapping_donor_checked;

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

/// Returns the registered mapping donor when `ptr` is non-null and falls
/// inside `[mapping, mapping + len)` of a live ADR 0012 registry entry, or null
/// otherwise.
#[inline]
pub(crate) fn checked_owned_donor(ptr: *const c_void) -> *mut u8 {
    if ptr.is_null() {
        return core::ptr::null_mut();
    }
    mapping_donor_checked(ptr.addr())
}

/// Returns `true` when `ptr` is non-null and falls inside a live mapping
/// registered in the ADR 0012 chunk registry.
#[cfg(test)]
#[inline]
pub(crate) fn is_owned_ptr(ptr: *const c_void) -> bool {
    !checked_owned_donor(ptr).is_null()
}
