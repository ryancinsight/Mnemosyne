//! Regression tests proving `allocate_large_or_huge_initialized` skips
//! redundant zeroing on fresh mappings when `B::FRESH_MAPPINGS_ZEROED` is
//! `true`, never overwrites zero-init allocations with `POISON_ALLOC_BYTE`
//! (`#490`), and still zeroes recycled mappings (`#510`).

use mnemosyne_arena::{HasSegmentPool, deallocate_large_or_huge, purge_segment_pool};
use mnemosyne_backend::MemoryBackendWrapper as DefaultBackend;
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::policy::{AllocPolicy, HardenedPolicy};

struct SentinelFreshBackend;

static SENTINEL_POOLS: mnemosyne_arena::segment::pool::BackendPools =
    mnemosyne_arena::segment::pool::BackendPools::new();

// SAFETY: test-only backend backed by `DefaultBackend`; fills newly mapped
// pages with `0x5A` strictly to observe whether `write_bytes` ran on fresh
// mappings when `FRESH_MAPPINGS_ZEROED` is `true`.
unsafe impl MemoryBackend for SentinelFreshBackend {
    const FRESH_MAPPINGS_ZEROED: bool = true;

    unsafe fn allocate(size: usize) -> *mut u8 {
        // SAFETY: delegated to `DefaultBackend`.
        let ptr = unsafe { DefaultBackend::allocate(size) };
        if !ptr.is_null() {
            // SAFETY: `ptr` is valid for writes of `size` bytes.
            unsafe { core::ptr::write_bytes(ptr, 0x5A, size) };
        }
        ptr
    }

    unsafe fn allocate_unadvised(size: usize) -> *mut u8 {
        // SAFETY: delegated to `Self::allocate` so sentinel fill always applies.
        unsafe { Self::allocate(size) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        // SAFETY: delegated to `DefaultBackend`.
        unsafe { DefaultBackend::deallocate(ptr, size) }
    }
}

impl mnemosyne_arena::segment::pool::private::Sealed for SentinelFreshBackend {}

impl HasSegmentPool for SentinelFreshBackend {
    #[inline(always)]
    fn pools() -> &'static mnemosyne_arena::segment::pool::BackendPools {
        &SENTINEL_POOLS
    }
}

#[test]
fn allocate_large_or_huge_initialized_skips_fresh_zero_and_never_poisons_zero_init() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    // SAFETY: test lock held; start from an empty pool so the first alloc is fresh.
    unsafe { purge_segment_pool::<SentinelFreshBackend>() };

    #[cfg(miri)]
    let size = 20 * 1024usize;
    #[cfg(not(miri))]
    let size = 64 * 1024usize;
    let align = 64usize;

    // SAFETY: `size != 0` and `align` is a power of two; all non-null blocks
    // are read inside `size`, freed once, and the pool is purged at exit.
    unsafe {
        let fresh = crate::validation::allocate_large_or_huge_initialized::<SentinelFreshBackend>(
            size,
            align,
            HardenedPolicy::ENABLE_POISONING,
            HardenedPolicy::ZERO_INITIALIZE,
            HardenedPolicy::POISON_ALLOC_BYTE,
        );
        assert!(!fresh.is_null());
        // Fresh mapping with `FRESH_MAPPINGS_ZEROED == true` must skip both
        // `write_bytes(0)` and `write_bytes(POISON_ALLOC_BYTE)`, preserving `0x5A`.
        assert!(
            core::slice::from_raw_parts(fresh, size)
                .iter()
                .all(|&b| b == 0x5A),
            "fresh zero-init mapping must skip write_bytes and never poison with 0xAD"
        );
        fresh.write_bytes(0xCC, size);
        let seg = mnemosyne_core::types::huge_back_pointer(fresh);
        let _ = deallocate_large_or_huge::<SentinelFreshBackend>(fresh, seg);

        // Recycled dirty mapping must be zeroed (never poisoned with 0xAD).
        let recycled = crate::validation::allocate_large_or_huge_initialized::<SentinelFreshBackend>(
            size,
            align,
            HardenedPolicy::ENABLE_POISONING,
            HardenedPolicy::ZERO_INITIALIZE,
            HardenedPolicy::POISON_ALLOC_BYTE,
        );
        assert!(!recycled.is_null());
        assert!(
            core::slice::from_raw_parts(recycled, size)
                .iter()
                .all(|&b| b == 0),
            "recycled mapping under zero-init must be zeroed"
        );
        let seg2 = mnemosyne_core::types::huge_back_pointer(recycled);
        let _ = deallocate_large_or_huge::<SentinelFreshBackend>(recycled, seg2);

        // Non-zero-init with poisoning enabled still writes `POISON_ALLOC_BYTE`.
        let poisoned = crate::validation::allocate_large_or_huge_initialized::<SentinelFreshBackend>(
            size,
            align,
            true,
            false,
            HardenedPolicy::POISON_ALLOC_BYTE,
        );
        assert!(!poisoned.is_null());
        assert!(
            core::slice::from_raw_parts(poisoned, size)
                .iter()
                .all(|&b| b == HardenedPolicy::POISON_ALLOC_BYTE),
            "poisoning without zero_init must write POISON_ALLOC_BYTE"
        );
        let seg3 = mnemosyne_core::types::huge_back_pointer(poisoned);
        let _ = deallocate_large_or_huge::<SentinelFreshBackend>(poisoned, seg3);

        purge_segment_pool::<SentinelFreshBackend>();
    }
}
