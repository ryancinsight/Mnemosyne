//! Storage for the table itself, independent of the backend owning each block.
//! Never allocate via the installed global allocator from a free path.

use super::types::PerCpuCache;
use core::ptr::NonNull;

#[cfg(not(target_arch = "wasm32"))]
use mnemosyne_backend::MemoryBackendWrapper as Backend;
#[cfg(not(target_arch = "wasm32"))]
use mnemosyne_core::{ALLOC_PAGE_BYTES, MemoryBackend, os};
#[cfg(target_arch = "wasm32")]
use std::alloc::{GlobalAlloc, Layout, System};

// Keep the exact release length independent of any later OS query. Check
// divisibility against the real OS page size before making the request.
#[cfg(not(target_arch = "wasm32"))]
const BYTES: usize = size_of::<PerCpuCache>().next_multiple_of(ALLOC_PAGE_BYTES);

// SAFETY invariant shared by both paths: the table contains only arrays of
// AtomicPtr<u8>, whose representation is that of raw pointers. All-zero
// bytes give empty (null) entries. Revisit this if either struct changes.
const _: () = assert!(!core::mem::needs_drop::<PerCpuCache>());

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn allocate() -> Option<NonNull<PerCpuCache>> {
    let _errno = os::ErrnoGuard::save();
    let page = os::os_page_size()?;
    if page < align_of::<PerCpuCache>() || !BYTES.is_multiple_of(page) {
        return None;
    }
    // SAFETY: nonzero whole pages, with sufficient alignment and extent.
    let base = NonNull::new(unsafe { Backend::allocate_unadvised(BYTES) })?;
    if !Backend::FRESH_MAPPINGS_ZEROED {
        // SAFETY: private writable mapping, not yet published. This also
        // handles Miri, where the backend does not promise fresh zeros.
        unsafe { base.as_ptr().write_bytes(0, size_of::<PerCpuCache>()) };
    }
    Some(base.cast())
}

/// # Safety
/// The caller exclusively owns this live base returned by `allocate`.
#[cfg(not(target_arch = "wasm32"))]
pub(super) unsafe fn release(base: NonNull<PerCpuCache>) {
    // SAFETY: same backend, original base and exact length. A failed OS
    // release remains charged by the wrapper. There is no owner to retry.
    let _released = unsafe { Backend::deallocate(base.cast().as_ptr(), BYTES) };
}

// The wasm backend delegates to the global allocator. Bypass it with the
// system allocator directly and keep the matching layout for deallocation.
#[cfg(target_arch = "wasm32")]
pub(super) fn allocate() -> Option<NonNull<PerCpuCache>> {
    // SAFETY: the table layout is nonzero and zeros are valid as above.
    NonNull::new(unsafe { System.alloc_zeroed(Layout::new::<PerCpuCache>()) }).map(NonNull::cast)
}

/// # Safety
/// The caller exclusively owns this live base returned by `allocate`.
#[cfg(target_arch = "wasm32")]
pub(super) unsafe fn release(base: NonNull<PerCpuCache>) {
    // SAFETY: same system allocator, original base and matching layout.
    unsafe { System.dealloc(base.cast().as_ptr(), Layout::new::<PerCpuCache>()) };
}
