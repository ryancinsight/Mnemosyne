use core::sync::atomic::Ordering;
use mnemosyne_core::policy::AllocPolicy;

use super::state::{
    DISABLE_CPU_CACHE, MAX_CACHED_BLOCKS, PER_CPU_CACHE, PER_CPU_CACHE_ENABLED, get_current_cpu_id,
    refresh_current_cpu_id,
};
use super::types::{CpuCacheSlot, PerCpuCacheHandle};

/// Tries to allocate a block from the provided backend-keyed per-CPU cache.
///
/// Returns null when the policy uses free-list encryption (HardenedPolicy):
/// the cache stores raw unencoded pointers that are incompatible with
/// per-page XOR keys.
#[inline(always)]
pub fn try_alloc_cpu_in<P: AllocPolicy>(cache_handle: &PerCpuCacheHandle, class: usize) -> *mut u8 {
    if P::ENABLE_FREE_LIST_ENCRYPTION {
        return core::ptr::null_mut();
    }
    try_alloc_cpu_raw_in(cache_handle, class)
}

/// Tries to allocate a block from the global per-CPU cache.
///
/// Kept for SemVer compatibility; backend-keyed callers should use
/// [`try_alloc_cpu_in`].
#[inline(always)]
pub fn try_alloc_cpu<P: AllocPolicy>(class: usize) -> *mut u8 {
    try_alloc_cpu_in::<P>(&PER_CPU_CACHE, class)
}

/// Non-generic SSOT for the CPU-cache allocation path.
///
/// Extracted from `try_alloc_cpu_in<P>` so StandardPolicy and SecurePolicy — both
/// non-encrypting — share one instantiation of the ~60-line body.
#[inline(always)]
fn try_alloc_cpu_raw_in(cache_handle: &PerCpuCacheHandle, class: usize) -> *mut u8 {
    if DISABLE_CPU_CACHE.load(Ordering::Relaxed) || !PER_CPU_CACHE_ENABLED.load(Ordering::Relaxed) {
        return core::ptr::null_mut();
    }

    // Avoid eagerly allocating the per-CPU table before any block has
    // ever been freed into it.
    let Some(cache) = cache_handle.try_get() else {
        return core::ptr::null_mut();
    };

    let mut cpu_id = get_current_cpu_id();
    let mut slot: &CpuCacheSlot = &cache.slots[cpu_id];
    let mut refreshed = false;

    for _ in 0..2 {
        let mut found_idx = None;
        let mut block_ptr = core::ptr::null_mut();

        for i in 0..MAX_CACHED_BLOCKS {
            let val = slot.blocks[class][i].load(Ordering::Relaxed);
            if !val.is_null() {
                found_idx = Some(i);
                block_ptr = val;
                break;
            }
        }

        let Some(idx) = found_idx else {
            if !refreshed {
                let new_cpu_id = refresh_current_cpu_id();
                if new_cpu_id != cpu_id {
                    cpu_id = new_cpu_id;
                    slot = &cache.slots[cpu_id];
                    refreshed = true;
                    continue;
                }
            }
            return core::ptr::null_mut();
        };

        // Strong, for the reason given on the matching exchange in
        // `try_free_cpu_in`: the retry budget here is for CPU migration, and a
        // spurious failure would spend it while reporting an empty cache.
        match slot.blocks[class][idx].compare_exchange(
            block_ptr,
            core::ptr::null_mut(),
            Ordering::Acquire,
            Ordering::Relaxed,
        ) {
            Ok(_) => {
                return block_ptr;
            }
            Err(_) => {
                if !refreshed {
                    let new_cpu_id = refresh_current_cpu_id();
                    if new_cpu_id != cpu_id {
                        cpu_id = new_cpu_id;
                        slot = &cache.slots[cpu_id];
                    }
                    refreshed = true;
                } else {
                    break;
                }
            }
        }
    }
    core::ptr::null_mut()
}

/// Tries to free a block back to the global per-CPU cache.
///
/// Kept for SemVer compatibility; backend-keyed callers should use
/// [`try_free_cpu_in`].
#[inline(always)]
pub fn try_free_cpu(ptr: *mut u8, class: usize, encrypted: bool) -> bool {
    try_free_cpu_in(&PER_CPU_CACHE, ptr, class, encrypted)
}

/// Tries to free a block back to the provided backend-keyed per-CPU cache.
///
/// The cache stores raw unencoded links, so an encrypted segment block must
/// never enter it even when the freeing call uses a standard policy.
#[inline(always)]
pub fn try_free_cpu_in(
    cache_handle: &PerCpuCacheHandle,
    ptr: *mut u8,
    class: usize,
    encrypted: bool,
) -> bool {
    if ptr.is_null() {
        return false;
    }

    if encrypted {
        return false;
    }

    if DISABLE_CPU_CACHE.load(Ordering::Relaxed) || !PER_CPU_CACHE_ENABLED.load(Ordering::Relaxed) {
        return false;
    }

    let mut cpu_id = get_current_cpu_id();
    // On allocation failure the caller still owns the block and routes it
    // to the page-local free list. Never invoke the infallible Deref here.
    let Some(cache) = cache_handle.try_get_or_init() else {
        return false;
    };

    let mut slot: &CpuCacheSlot = &cache.slots[cpu_id];
    let mut refreshed = false;

    for _ in 0..2 {
        match try_insert(&slot.blocks[class], ptr) {
            Insert::Stored => return true,
            Insert::Full => {
                if !refreshed {
                    let new_cpu_id = refresh_current_cpu_id();
                    if new_cpu_id != cpu_id {
                        cpu_id = new_cpu_id;
                        slot = &cache.slots[cpu_id];
                        refreshed = true;
                        continue;
                    }
                }
                return false;
            }
            Insert::Contended => {
                if !refreshed {
                    let new_cpu_id = refresh_current_cpu_id();
                    if new_cpu_id != cpu_id {
                        cpu_id = new_cpu_id;
                        slot = &cache.slots[cpu_id];
                    }
                    refreshed = true;
                } else {
                    break;
                }
            }
        }
    }
    false
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Insert {
    Stored,
    Full,
    Contended,
}

/// Scan and claim one row. The caller owns the CPU migration retry budget.
#[inline(always)]
pub(super) fn try_insert(
    row: &[core::sync::atomic::AtomicPtr<u8>; MAX_CACHED_BLOCKS],
    ptr: *mut u8,
) -> Insert {
    // Scan every entry for duplicates, even past the first hole.
    // Independent bits avoid a serial chain of first-empty selections.
    const _: () = assert!(MAX_CACHED_BLOCKS <= usize::BITS as usize);
    let mut empty = 0_usize;
    for (i, entry) in row.iter().enumerate() {
        let val = entry.load(Ordering::Relaxed);
        if val == ptr {
            mnemosyne_core::abort::abort_on_corruption(
                "per-CPU cache: block already cached (double free)",
            );
        }
        empty |= usize::from(val.is_null()) << i;
    }

    if empty == 0 {
        return Insert::Full;
    }
    let idx = empty.trailing_zeros() as usize;

    // Strong, not weak. The two-round budget in the caller exists for
    // *CPU migration* — the retry re-reads the processor id and moves
    // to the new core's slot. A weak exchange may fail spuriously with
    // the slot empty and uncontended, which spends that budget on a
    // non-event and then reports "cache unavailable" for a cache that
    // was in fact available. Miri models spurious failure deliberately
    // and caught exactly that; real LL/SC targets do it too. A strong
    // failure means the slot genuinely changed under us, which is the
    // condition the retry is written for.
    match row[idx].compare_exchange(
        core::ptr::null_mut(),
        ptr,
        Ordering::Release,
        Ordering::Relaxed,
    ) {
        Ok(_) => Insert::Stored,
        Err(_) => Insert::Contended,
    }
}
