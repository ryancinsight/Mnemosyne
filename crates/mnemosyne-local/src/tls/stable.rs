//! Stable-channel TLS providers using `thread_local!` macros.
//!
//! `StandardTls` accesses the slot through a direct `thread_local!` lookup.
//! `CachedCellTls` caches the raw allocator pointer in a `Cell<*mut c_void>` to
//! bypass lazy-initialization overhead on hot paths.

use super::traits::{TlsProvider, TlsSlotAccess};
use crate::ThreadAllocator;
use crate::tls_slot::LocalAllocatorSlot;
use mnemosyne_arena::HasSegmentPool;

/// Portable TLS provider using direct standard `std::thread_local!` lookups.
pub struct StandardTls<B, S>(core::marker::PhantomData<(B, S)>);

impl<B: HasSegmentPool, S: TlsSlotAccess<B>> TlsProvider<B> for StandardTls<B, S> {
    const IDENTIFIER: &'static str = "StandardTls";

    #[inline(always)]
    fn with_allocator<R>(f: impl FnOnce(&mut ThreadAllocator<B>) -> R) -> Option<R> {
        S::slot_access_armed(f)
    }

    #[inline(always)]
    unsafe fn with_allocator_unguarded<R>(
        f: impl FnOnce(&mut ThreadAllocator<B>) -> R,
    ) -> Option<R> {
        // SAFETY: caller's no-re-entry contract forwarded unchanged.
        unsafe { S::slot_access_unguarded(f) }
    }

    #[inline(always)]
    fn get_allocator_ptr() -> *mut core::ffi::c_void {
        super::with_tls_init_guard(|| S::try_get_slot_standard(|slot| slot.allocator_ptr()))
            .flatten()
            .unwrap_or(core::ptr::null_mut())
    }
    // get_allocator_ptr_raw uses the TlsProvider default (delegates to get_allocator_ptr)
    // since StandardTls has no fast raw-cache path — both return the same value.
}

/// Portable TLS provider that caches the raw slot pointer in a standard `thread_local!` `Cell`.
///
/// Bypasses lazy-initialization overhead of the full allocator slot on subsequent accesses.
pub struct CachedCellTls<B, S>(core::marker::PhantomData<(B, S)>);

#[inline(always)]
fn init_cached_allocator_ptr<
    const ARM_THREAD_EXIT: bool,
    B: HasSegmentPool,
    S: TlsSlotAccess<B>,
>() -> *mut core::ffi::c_void {
    let alloc_ptr = super::with_tls_init_guard(|| {
        S::try_get_slot_standard(|slot| {
            let alloc_ptr = slot.allocator_ptr();
            slot.clear_cache.set(Some(S::clear_cached_cell));
            S::get_cached_cell(|cell| cell.set(alloc_ptr));
            alloc_ptr
        })
    })
    .flatten()
    .unwrap_or(core::ptr::null_mut());
    #[cfg(nightly_tls_active)]
    if ARM_THREAD_EXIT && !alloc_ptr.is_null() {
        S::get_slot_nightly(|slot| S::arm_thread_exit(slot));
    }
    #[cfg(not(nightly_tls_active))]
    let _ = ARM_THREAD_EXIT;
    alloc_ptr
}

impl<B: HasSegmentPool, S: TlsSlotAccess<B>> TlsProvider<B> for CachedCellTls<B, S> {
    const IDENTIFIER: &'static str = "CachedCellTls";

    #[inline(always)]
    fn with_allocator<R>(f: impl FnOnce(&mut ThreadAllocator<B>) -> R) -> Option<R> {
        let ptr = S::get_cached_cell(|cell| cell.get());
        if !ptr.is_null() {
            // SAFETY: a non-null `ptr` in this thread's cache cell was written by
            // this thread's own `slot.allocator_ptr()` in the init branch below
            // (== the allocator address, by the slot's offset-0 invariant).
            // The cell is a thread-local `Cell`, so the pointee is exclusive to
            // the current thread (no cross-thread aliasing); `is_allocating`
            // rejects nested same-thread access before a second `&mut` exists.
            unsafe { LocalAllocatorSlot::<B>::with_allocator(ptr, f) }
        } else {
            let alloc_ptr = init_cached_allocator_ptr::<true, B, S>();
            if alloc_ptr.is_null() {
                return None;
            }
            // SAFETY: `alloc_ptr` is this slot's own live non-null address.
            unsafe { LocalAllocatorSlot::<B>::with_allocator(alloc_ptr, f) }
        }
    }

    #[inline(always)]
    unsafe fn with_allocator_unguarded<R>(
        f: impl FnOnce(&mut ThreadAllocator<B>) -> R,
    ) -> Option<R> {
        let ptr = S::get_cached_cell(|cell| cell.get());
        if !ptr.is_null() {
            // SAFETY: `ptr` is this thread's own `LocalAllocatorSlot` address
            // cached below. `is_allocating` lives as a sibling field outside
            // `ThreadAllocator` and is read via a raw place projection before
            // forming any reference, so checking it never aliases a live
            // protected `&mut ThreadAllocator` (MN-440). The caller upholds
            // `with_allocator_unguarded`'s no-re-entry contract.
            unsafe { LocalAllocatorSlot::<B>::with_allocator_unguarded(ptr, f) }
        } else {
            let alloc_ptr = init_cached_allocator_ptr::<true, B, S>();
            if alloc_ptr.is_null() {
                return None;
            }
            // SAFETY: `alloc_ptr` is this slot's own live non-null address,
            // just cached above. `ptr` must not be used here: reaching this
            // branch means it is null, and the callee projects a field through
            // it before any null check.
            unsafe { LocalAllocatorSlot::<B>::with_allocator_unguarded(alloc_ptr, f) }
        }
    }

    #[inline(always)]
    fn get_allocator_ptr() -> *mut core::ffi::c_void {
        let ptr = S::get_cached_cell(|cell| cell.get());
        if !ptr.is_null() {
            ptr
        } else {
            init_cached_allocator_ptr::<false, B, S>()
        }
    }

    #[inline(always)]
    fn get_allocator_ptr_raw() -> *mut core::ffi::c_void {
        S::get_cached_cell(|cell| cell.get())
    }
}
