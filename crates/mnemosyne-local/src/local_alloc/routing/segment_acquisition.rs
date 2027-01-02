//! Policy-compatible segment acquisition for the cold allocation path.
//!
//! [`acquire_policy_compatible_segment`] is the terminal stage of the cold
//! route: it acquires a free segment, an orphan from the encryption-mode
//! partition matching `enable_encryption`, or a fresh OS mapping without ever
//! hiding incompatible orphans off-pool across `map_fresh_segment`.

use mnemosyne_arena::{AcquiredSegment, HasSegmentPool, acquire_segment_for_mode};

/// Acquires a segment compatible with `enable_encryption` (`false` =
/// unencrypted free lists, `true` = encrypted free lists).
///
/// An orphan's live free chains are encoded under the segment's recorded
/// `free_list_encrypted` mode with the per-page keys already in its header,
/// while the owner-side allocation hot paths (`pop_block`, page initialization)
/// select encryption statically from `P`; local free paths use the recorded
/// mode. Because [`HasSegmentPool::global_orphan_pool_for`] partitions orphans
/// by `free_list_encrypted`, [`acquire_segment_for_mode`] pops directly from
/// the matching partition: incompatible orphans remain visible in the opposite
/// partition throughout `map_fresh_segment` with zero deferral or `O(K)`
/// re-push lock churn.
///
/// If an external caller ever filed an orphan into the wrong partition, this
/// function immediately re-files it into `global_orphan_pool_for(actual)` so it
/// stays visible and retries.
///
/// # Safety
///
/// Same contract as [`acquire_segment_for_mode`]: the global pools must contain
/// valid, initialized `Segment`s. The returned segment (if any) is exclusively
/// owned by the caller, and an [`AcquiredSegment::Orphan`] must be adopted with
/// its live pages intact.
///
/// `enable_encryption` must equal `P::ENABLE_FREE_LIST_ENCRYPTION` for the
/// policy `P` that will own the returned segment; it is passed as a plain
/// `bool` so this function compiles once per `B` rather than once per `(P, B)`.
#[inline(never)]
pub(super) unsafe fn acquire_policy_compatible_segment<B: HasSegmentPool>(
    enable_encryption: bool,
) -> Option<AcquiredSegment> {
    loop {
        // SAFETY: forwarded from this function's contract; every orphan popped
        // is either returned for adoption with live pages intact or re-filed
        // into its matching orphan partition below.
        let acquired = unsafe { acquire_segment_for_mode::<B>(enable_encryption) }?;
        let AcquiredSegment::Orphan(seg_ptr) = acquired else {
            return Some(acquired);
        };
        // SAFETY: `seg_ptr` is the initialized, exclusively-owned orphan just
        // returned by `acquire_segment_for_mode`; `free_list_encrypted` is its
        // recorded chain-encoding mode.
        let actual_encrypted = unsafe { (*seg_ptr).free_list_encrypted };
        if actual_encrypted == enable_encryption {
            return Some(acquired);
        }
        // Defensive self-healing if a caller filed an orphan into the wrong
        // partition: re-file it immediately into its matching partition so it
        // stays visible and is never held off-pool across `map_fresh_segment`.
        // SAFETY: `seg_ptr` is exclusively owned; clear its pool link before
        // returning ownership to the matching orphan partition.
        unsafe {
            (*seg_ptr)
                .next_free_segment
                .store(core::ptr::null_mut(), core::sync::atomic::Ordering::Relaxed);
            B::global_orphan_pool_for(actual_encrypted).push_unbounded(seg_ptr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use mnemosyne_arena::segment::pool::BackendPools;
    use mnemosyne_arena::{allocate_segment, deallocate_segment, purge_segment_pool};
    use mnemosyne_core::MemoryBackend;
    use mnemosyne_core::constants::SEGMENT_ALIGN;
    use std::sync::Mutex;

    struct PartitionWatchBackend;

    static PARTITION_POOLS: BackendPools = BackendPools::new();
    static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
    static OBSERVED_ENCRYPTED_ORPHANS_DURING_ALLOC: AtomicUsize = AtomicUsize::new(0);
    static PARTITION_LOCK: Mutex<()> = Mutex::new(());

    // SAFETY: test-only aligned host allocator delegating to std::alloc while
    // observing orphan-pool visibility during fresh segment mappings.
    unsafe impl MemoryBackend for PartitionWatchBackend {
        unsafe fn allocate(size: usize) -> *mut u8 {
            ALLOC_CALLS.fetch_add(1, Ordering::SeqCst);
            OBSERVED_ENCRYPTED_ORPHANS_DURING_ALLOC.store(
                PartitionWatchBackend::global_orphan_pool_for(true).retained_count(),
                Ordering::SeqCst,
            );
            let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
                .expect("SEGMENT_ALIGN is a valid power-of-two alignment");
            // SAFETY: layout has non-zero size.
            unsafe { std::alloc::alloc(layout) }
        }

        unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
            let layout = std::alloc::Layout::from_size_align(size, SEGMENT_ALIGN)
                .expect("SEGMENT_ALIGN is a valid power-of-two alignment");
            // SAFETY: `ptr` was allocated with this exact layout above.
            unsafe { std::alloc::dealloc(ptr, layout) };
            true
        }
    }

    impl mnemosyne_arena::segment::pool::private::Sealed for PartitionWatchBackend {}

    impl HasSegmentPool for PartitionWatchBackend {
        fn pools() -> &'static BackendPools {
            &PARTITION_POOLS
        }
    }

    fn drain_watch_pools() {
        for encrypted in [false, true] {
            while let Some(seg) = PartitionWatchBackend::global_orphan_pool_for(encrypted).pop() {
                // SAFETY: test holds `PARTITION_LOCK`; popped segment is exclusively owned.
                unsafe { deallocate_segment::<PartitionWatchBackend>(seg) };
            }
        }
        // SAFETY: test holds `PARTITION_LOCK`; free pool holds exclusively owned segments.
        unsafe { purge_segment_pool::<PartitionWatchBackend>() };
    }

    /// Regression test for #505: with `K = 16` seeded `HardenedPolicy`
    /// (encrypted) orphans, a `StandardPolicy` (unencrypted) cold segment
    /// acquisition must keep all 16 encrypted orphans visible in the pool
    /// throughout `B::allocate` without popping or re-pushing them.
    #[test]
    fn standard_acquisition_keeps_hardened_orphans_visible_during_map_fresh() {
        const K: usize = 16;
        let _guard = PARTITION_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drain_watch_pools();

        // Seed K = 16 encrypted (HardenedPolicy) orphans.
        for _ in 0..K {
            // SAFETY: `PARTITION_LOCK` serializes all pool accesses for this backend.
            let seg = unsafe { allocate_segment::<PartitionWatchBackend>() }
                .expect("test segment allocation must succeed");
            // SAFETY: `seg` is newly mapped and exclusively owned.
            unsafe {
                (*seg).free_list_encrypted = true;
                (*seg).pages[1].block_size = mnemosyne_core::BlockBytes::new(64);
                (*seg).pages[1].alloc_count = 1;
                (*seg).page_occupied_mask |= 1 << 1;
                PartitionWatchBackend::global_orphan_pool_for(true).push_unbounded(seg);
            }
        }
        // Ensure free pool and unencrypted orphan partition are empty so
        // `StandardPolicy` (`enable_encryption = false`) must call `B::allocate`.
        // SAFETY: `PARTITION_LOCK` held.
        unsafe { purge_segment_pool::<PartitionWatchBackend>() };
        assert_eq!(
            PartitionWatchBackend::global_orphan_pool_for(false).retained_count(),
            0
        );
        assert_eq!(
            PartitionWatchBackend::global_orphan_pool_for(true).retained_count(),
            K
        );

        ALLOC_CALLS.store(0, Ordering::SeqCst);
        OBSERVED_ENCRYPTED_ORPHANS_DURING_ALLOC.store(0, Ordering::SeqCst);

        // Cold acquisition for `StandardPolicy` (`enable_encryption = false`).
        // SAFETY: pools contain only valid initialized segments from above.
        let acquired = unsafe { acquire_policy_compatible_segment::<PartitionWatchBackend>(false) };
        let fresh = match acquired {
            Some(AcquiredSegment::Free(seg)) => seg,
            other => panic!("expected fresh Free segment for StandardPolicy, got {other:?}"),
        };

        assert_eq!(
            ALLOC_CALLS.load(Ordering::SeqCst),
            1,
            "StandardPolicy acquisition must map exactly one fresh segment"
        );
        assert_eq!(
            OBSERVED_ENCRYPTED_ORPHANS_DURING_ALLOC.load(Ordering::SeqCst),
            K,
            "all {K} HardenedPolicy orphans must remain visible in the orphan pool during B::allocate"
        );
        assert_eq!(
            PartitionWatchBackend::global_orphan_pool_for(true).retained_count(),
            K,
            "all {K} HardenedPolicy orphans must remain in the encrypted orphan partition"
        );

        // A HardenedPolicy acquisition (`enable_encryption = true`) immediately adopts one.
        // SAFETY: pools contain valid initialized segments.
        let hardened = unsafe { acquire_policy_compatible_segment::<PartitionWatchBackend>(true) };
        let adopted = match hardened {
            Some(AcquiredSegment::Orphan(seg)) => seg,
            other => panic!("expected encrypted Orphan for HardenedPolicy, got {other:?}"),
        };
        assert_eq!(
            PartitionWatchBackend::global_orphan_pool_for(true).retained_count(),
            K - 1
        );

        // Clean up every segment so Miri reports zero leaks.
        // SAFETY: all segments are exclusively owned under `PARTITION_LOCK`.
        unsafe {
            deallocate_segment::<PartitionWatchBackend>(fresh);
            deallocate_segment::<PartitionWatchBackend>(adopted);
        }
        drain_watch_pools();
    }

    /// Verifies the defensive self-healing branch: an encrypted orphan misfiled
    /// into the unencrypted partition is immediately re-filed into
    /// `global_orphan_pool_for(true)` *before* `B::allocate` runs, keeping it
    /// visible during `map_fresh_segment`.
    #[test]
    fn misfiled_encrypted_orphan_self_heals_before_map_fresh() {
        let _guard = PARTITION_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drain_watch_pools();

        // SAFETY: `PARTITION_LOCK` serializes all pool accesses for this backend.
        let misfiled = unsafe { allocate_segment::<PartitionWatchBackend>() }
            .expect("test segment allocation must succeed");
        // SAFETY: `misfiled` is newly mapped and exclusively owned.
        unsafe {
            (*misfiled).free_list_encrypted = true;
            (*misfiled).pages[1].block_size = mnemosyne_core::BlockBytes::new(64);
            (*misfiled).pages[1].alloc_count = 1;
            (*misfiled).page_occupied_mask |= 1 << 1;
            // Deliberately file an encrypted orphan into the unencrypted partition.
            PartitionWatchBackend::global_orphan_pool_for(false).push_unbounded(misfiled);
            purge_segment_pool::<PartitionWatchBackend>();
        }
        assert_eq!(
            PartitionWatchBackend::global_orphan_pool_for(false).retained_count(),
            1
        );
        assert_eq!(
            PartitionWatchBackend::global_orphan_pool_for(true).retained_count(),
            0
        );

        ALLOC_CALLS.store(0, Ordering::SeqCst);
        OBSERVED_ENCRYPTED_ORPHANS_DURING_ALLOC.store(0, Ordering::SeqCst);

        // SAFETY: pools contain valid initialized segments.
        let acquired = unsafe { acquire_policy_compatible_segment::<PartitionWatchBackend>(false) };
        let fresh = match acquired {
            Some(AcquiredSegment::Free(seg)) => seg,
            other => panic!("expected fresh Free segment after self-heal, got {other:?}"),
        };

        assert_eq!(ALLOC_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(
            OBSERVED_ENCRYPTED_ORPHANS_DURING_ALLOC.load(Ordering::SeqCst),
            1,
            "misfiled encrypted orphan must be re-filed and visible in encrypted partition BEFORE B::allocate"
        );
        assert_eq!(
            PartitionWatchBackend::global_orphan_pool_for(false).retained_count(),
            0
        );
        assert_eq!(
            PartitionWatchBackend::global_orphan_pool_for(true).retained_count(),
            1
        );

        // SAFETY: `fresh` is exclusively owned under `PARTITION_LOCK`.
        unsafe { deallocate_segment::<PartitionWatchBackend>(fresh) };
        drain_watch_pools();
    }
}
