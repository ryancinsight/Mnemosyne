//! Tests for const-layout zeroed/free fast paths, `bin_stats` toggle,
//! per-backend `PerCpuCache` isolation, and `commit_in_place_free` zeroed-mask
//! clearing on shared TLS policy slots.

use super::*;
use crate::bin_stats::{bin_stats_enabled, reset_bin_stats, set_bin_stats_enabled};
use crate::free_helpers::commit_in_place_free;
use crate::{
    thread_alloc, thread_alloc_zeroed_sized, thread_alloc_zeroed_typed, thread_free,
    thread_free_sized, thread_free_typed,
};
use mnemosyne_core::size_class::size_to_class;
use mnemosyne_core::types::{Page, locate_segment};
use std::sync::{Mutex, PoisonError};

static BIN_STATS_LOCK: Mutex<()> = Mutex::new(());

struct RestoreBinStats(bool);

impl RestoreBinStats {
    fn set(enabled: bool) -> Self {
        let prev = bin_stats_enabled();
        set_bin_stats_enabled(enabled);
        Self(prev)
    }
}

impl Drop for RestoreBinStats {
    fn drop(&mut self) {
        set_bin_stats_enabled(self.0);
    }
}

#[test]
fn const_sized_and_typed_zeroed_round_trips() {
    // SAFETY: matched const layout and typed alloc/free calls.
    unsafe {
        let p = thread_alloc_zeroed_sized::<StandardPolicy, MemoryBackendWrapper, 64, 16>();
        assert!(!p.is_null());
        assert!(core::slice::from_raw_parts(p, 64).iter().all(|&b| b == 0));
        p.write_bytes(0xAA, 64);
        thread_free_sized::<StandardPolicy, MemoryBackendWrapper, 64, 16>(p);

        let p2 = thread_alloc_zeroed_sized::<StandardPolicy, MemoryBackendWrapper, 64, 16>();
        assert!(!p2.is_null());
        assert!(core::slice::from_raw_parts(p2, 64).iter().all(|&b| b == 0));
        thread_free_sized::<StandardPolicy, MemoryBackendWrapper, 64, 16>(p2);

        let typed = thread_alloc_zeroed_typed::<StandardPolicy, MemoryBackendWrapper, [u64; 16]>();
        assert!(!typed.is_null());
        assert_eq!(typed.read(), [0_u64; 16]);
        thread_free_typed::<StandardPolicy, MemoryBackendWrapper, [u64; 16]>(typed);

        // ZST must not route through `LAYOUT_PROVES_SMALL`.
        let zst = thread_alloc_zeroed_typed::<StandardPolicy, MemoryBackendWrapper, ()>();
        thread_free_typed::<StandardPolicy, MemoryBackendWrapper, ()>(zst);

        // Medium and large const-sized round-trips.
        let med = thread_alloc_zeroed_sized::<
            StandardPolicy,
            MemoryBackendWrapper,
            { 2 * ALLOC_PAGE_BYTES },
            64,
        >();
        assert!(!med.is_null());
        assert!(
            core::slice::from_raw_parts(med, 2 * ALLOC_PAGE_BYTES)
                .iter()
                .all(|&b| b == 0)
        );
        thread_free_sized::<StandardPolicy, MemoryBackendWrapper, { 2 * ALLOC_PAGE_BYTES }, 64>(
            med,
        );

        let large_size = 16 * ALLOC_PAGE_BYTES;
        let large = thread_alloc_zeroed_sized::<
            StandardPolicy,
            MemoryBackendWrapper,
            { 16 * ALLOC_PAGE_BYTES },
            64,
        >();
        assert!(!large.is_null());
        assert!(
            core::slice::from_raw_parts(large, large_size)
                .iter()
                .all(|&b| b == 0)
        );
        thread_free_sized::<StandardPolicy, MemoryBackendWrapper, { 16 * ALLOC_PAGE_BYTES }, 64>(
            large,
        );
    }
}

#[test]
fn bin_stats_toggle_suppresses_recording() {
    let _guard = BIN_STATS_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreBinStats::set(false);
    assert!(!bin_stats_enabled());
    reset_bin_stats();

    let before = crate::bin_stats::total_alloc_count();
    let mut ptrs = std::vec::Vec::new();
    for _ in 0..64 {
        // SAFETY: valid small allocation.
        let p = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(48, 8) };
        assert!(!p.is_null());
        ptrs.push(p);
    }
    for p in ptrs {
        // SAFETY: freed once on owning thread.
        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(p) };
    }
    crate::bin_stats::flush_tls_stats();
    let after = crate::bin_stats::total_alloc_count();
    assert_eq!(after, before, "disabled bin_stats must not record activity");
}

#[test]
fn commit_in_place_free_clears_zeroed_mask_on_shared_slot() {
    // Allocate two small blocks on the same page so freeing one keeps
    // `alloc_count >= 1` and hits `commit_in_place_free`.
    // SAFETY: valid small allocations on one thread.
    unsafe {
        let p1 = thread_alloc::<StandardPolicy, MemoryBackendWrapper>(32, 8);
        let p2 = thread_alloc::<StandardPolicy, MemoryBackendWrapper>(32, 8);
        assert!(!p1.is_null() && !p2.is_null());
        let (seg, idx) = locate_segment(p1);
        let (seg2, idx2) = locate_segment(p2);
        assert_eq!(seg, seg2);
        assert_eq!(idx, idx2);
        assert!(idx > 0);
        let page = Page::page_in_segment(seg, idx);
        let count = (*page).alloc_count;
        assert!(count >= 2);
        let bit = 1_u32 << idx;
        (*seg).page_zeroed_mask |= bit;

        commit_in_place_free::<StandardPolicy>(p1.cast::<Block>(), page, 0, false, count, false);
        assert_eq!(
            (*seg).page_zeroed_mask & bit,
            0,
            "commit_in_place_free must clear page_zeroed_mask unconditionally"
        );
        thread_free::<StandardPolicy, MemoryBackendWrapper>(p2);
    }
}

#[test]
fn per_backend_cpu_cache_is_isolated() {
    let class = size_to_class(32).expect("32-byte class exists");
    let cache_a = crate::per_cpu::PerCpuCacheHandle::new();
    let cache_b = crate::per_cpu::PerCpuCacheHandle::new();

    // SAFETY: allocate a real block so freeing into `cache_a` and retrieving it
    // back keeps the pointer valid and properly freed afterward.
    let ptr = unsafe { thread_alloc::<StandardPolicy, MemoryBackendWrapper>(32, 8) };
    assert!(!ptr.is_null());

    if crate::per_cpu::try_free_cpu_in(&cache_a, ptr, class, false) {
        let from_b = crate::per_cpu::try_alloc_cpu_in::<StandardPolicy>(&cache_b, class);
        assert!(
            from_b.is_null(),
            "cache_b must not observe blocks freed into cache_a"
        );
        let from_a = crate::per_cpu::try_alloc_cpu_in::<StandardPolicy>(&cache_a, class);
        assert_eq!(from_a, ptr, "cache_a should return the block freed into it");
        // SAFETY: `from_a == ptr` is owned exclusively again.
        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(from_a) };
    } else {
        // Under configurations where per-CPU cache is disabled (e.g. Miri),
        // free normally after confirming both handles return null.
        assert!(crate::per_cpu::try_alloc_cpu_in::<StandardPolicy>(&cache_b, class).is_null());
        // SAFETY: `ptr` was never stored in `cache_a`.
        unsafe { thread_free::<StandardPolicy, MemoryBackendWrapper>(ptr) };
    }
}
