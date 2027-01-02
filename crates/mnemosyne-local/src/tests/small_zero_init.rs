//! Regression tests for small-page zero-init skipping (`BlockZeroState`),
//! OS-zero-reset recycling, and per-page idle reset on pinned-survivor segments.

use crate::local_alloc::ThreadAllocator;
use crate::local_alloc::page::{BlockZeroState, try_allocate_page_local_with_zero_state};
use core::sync::atomic::{AtomicUsize, Ordering};
use mnemosyne_arena::{HasSegmentPool, purge_segment_pool, reset_empty_pages_in_segment};
use mnemosyne_backend::MemoryBackendWrapper as DefaultBackend;
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, PAGES_PER_SEGMENT};
use mnemosyne_core::options::{MnemosyneOptions, ThpMode, get_options, set_options};
use mnemosyne_core::policy::{SecurePolicy, StandardPolicy};
use mnemosyne_core::size_class::{class_to_max_blocks, size_to_class};
use mnemosyne_core::types::{Block, Page};

struct RestoreOptions(MnemosyneOptions);

impl Drop for RestoreOptions {
    fn drop(&mut self) {
        set_options(self.0);
    }
}

struct SentinelZeroBackend;

static ZERO_POOLS: mnemosyne_arena::segment::pool::BackendPools =
    mnemosyne_arena::segment::pool::BackendPools::new();
static ZERO_RESET_CALLS: AtomicUsize = AtomicUsize::new(0);
static NON_ZERO_RESET_CALLS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: test backend wrapping `DefaultBackend`; fills fresh and zero-reset
// mappings with `0x5A` so tests can observe whether `write_bytes(0)` ran.
unsafe impl MemoryBackend for SentinelZeroBackend {
    const SUPPORTS_PAGE_RESET: bool = true;
    const SUPPORTS_ZEROING_RESET: bool = true;
    const FRESH_MAPPINGS_ZEROED: bool = true;

    unsafe fn allocate(size: usize) -> *mut u8 {
        // SAFETY: delegated to `DefaultBackend`.
        let ptr = unsafe { DefaultBackend::allocate(size) };
        if !ptr.is_null() {
            // SAFETY: `ptr` covers `size` writable bytes.
            unsafe { core::ptr::write_bytes(ptr, 0x5A, size) };
        }
        ptr
    }

    unsafe fn allocate_unadvised(size: usize) -> *mut u8 {
        // SAFETY: delegated to `Self::allocate`.
        unsafe { Self::allocate(size) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        // SAFETY: delegated to `DefaultBackend`.
        unsafe { DefaultBackend::deallocate(ptr, size) }
    }

    unsafe fn page_reset(ptr: *mut u8, size: usize) -> bool {
        NON_ZERO_RESET_CALLS.fetch_add(1, Ordering::Relaxed);
        !ptr.is_null() && size > 0
    }

    unsafe fn page_zero_reset(ptr: *mut u8, size: usize) -> bool {
        if ptr.is_null() || size == 0 {
            return false;
        }
        ZERO_RESET_CALLS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: caller guarantees `ptr..ptr+size` is exclusively owned.
        unsafe { core::ptr::write_bytes(ptr, 0x5A, size) };
        true
    }
}

impl mnemosyne_arena::segment::pool::private::Sealed for SentinelZeroBackend {}

impl HasSegmentPool for SentinelZeroBackend {
    #[inline(always)]
    fn pools() -> &'static mnemosyne_arena::segment::pool::BackendPools {
        &ZERO_POOLS
    }
}

struct NonZeroFreshBackend;

static NON_ZERO_POOLS: mnemosyne_arena::segment::pool::BackendPools =
    mnemosyne_arena::segment::pool::BackendPools::new();

// SAFETY: test backend advertising neither fresh zeroing nor zeroing reset.
unsafe impl MemoryBackend for NonZeroFreshBackend {
    const SUPPORTS_PAGE_RESET: bool = true;
    const SUPPORTS_ZEROING_RESET: bool = false;
    const FRESH_MAPPINGS_ZEROED: bool = false;

    unsafe fn allocate(size: usize) -> *mut u8 {
        // SAFETY: delegated to `DefaultBackend`.
        let ptr = unsafe { DefaultBackend::allocate(size) };
        if !ptr.is_null() {
            // SAFETY: `ptr` covers `size` writable bytes.
            unsafe { core::ptr::write_bytes(ptr, 0x77, size) };
        }
        ptr
    }

    unsafe fn allocate_unadvised(size: usize) -> *mut u8 {
        // SAFETY: delegated to `Self::allocate`.
        unsafe { Self::allocate(size) }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        // SAFETY: delegated to `DefaultBackend`.
        unsafe { DefaultBackend::deallocate(ptr, size) }
    }

    unsafe fn page_reset(ptr: *mut u8, size: usize) -> bool {
        !ptr.is_null() && size > 0
    }
}

impl mnemosyne_arena::segment::pool::private::Sealed for NonZeroFreshBackend {}

impl HasSegmentPool for NonZeroFreshBackend {
    #[inline(always)]
    fn pools() -> &'static mnemosyne_arena::segment::pool::BackendPools {
        &NON_ZERO_POOLS
    }
}

unsafe fn apply_zero_state(ptr: *mut u8, size: usize, state: BlockZeroState) {
    // SAFETY: caller guarantees `ptr` is valid for `size` writable bytes.
    unsafe {
        match state {
            BlockZeroState::CleanAll => {}
            BlockZeroState::CleanExceptFreeHeader => {
                core::ptr::write_bytes(ptr, 0, size.min(Block::FREE_LIST_HEADER_BYTES));
            }
            BlockZeroState::Dirty => {
                core::ptr::write_bytes(ptr, 0, size);
            }
        }
    }
}

#[test]
fn small_zero_init_skips_fresh_and_zero_reset_pages_but_zeroes_dirty_blocks() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    let _restore = RestoreOptions(get_options());
    set_options(
        MnemosyneOptions::default()
            .with_allow_thp(ThpMode::Never)
            .with_minimal_purge_size(ALLOC_PAGE_BYTES)
            .with_max_retained_segments(0),
    );
    // SAFETY: test lock held; start from an empty pool.
    unsafe { purge_segment_pool::<SentinelZeroBackend>() };
    ZERO_RESET_CALLS.store(0, Ordering::Relaxed);

    let class = size_to_class(64).expect("64B class exists");
    let block_size = 64usize;

    // 1. StandardPolicy: fresh bump page yields CleanAll; freed block yields Dirty;
    //    OS-zero-reset recycled empty page yields CleanAll again.
    {
        let mut alloc = ThreadAllocator::<SentinelZeroBackend>::new();
        // SAFETY: `alloc` is live and `class` is valid.
        let (first, z1) = unsafe {
            alloc.alloc_cold_skip_head_reclaim_with_zero_state::<StandardPolicy>(
                class,
                false,
                core::ptr::null_mut(),
            )
        };
        assert!(!first.is_null());
        assert_eq!(z1, BlockZeroState::CleanAll);
        // SAFETY: applying CleanAll must skip write_bytes and preserve sentinel `0x5A`.
        unsafe {
            apply_zero_state(first, block_size, z1);
            assert!(
                core::slice::from_raw_parts(first, block_size)
                    .iter()
                    .all(|&b| b == 0x5A)
            );
            first.write_bytes(0xCC, block_size);
        }

        let page = alloc.active_pages[class]
            .expect("active page present")
            .as_ptr();
        // SAFETY: `page` is live and owned by `alloc`.
        let seg = unsafe { Page::parent_segment_of(page) };
        let page_idx = unsafe { (*page).index_in_segment() };

        // Freeing back onto `free` makes next pop Dirty.
        // SAFETY: `first` was just allocated from `page` in `seg`.
        unsafe {
            let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, SentinelZeroBackend>(
                &mut alloc,
                first.cast(),
                page,
                seg,
                page_idx,
            );
            let (reused, z_dirty) = try_allocate_page_local_with_zero_state::<StandardPolicy>(page)
                .expect("freed block available");
            assert_eq!(z_dirty, BlockZeroState::Dirty);
            apply_zero_state(reused.as_ptr().cast(), block_size, z_dirty);
            assert!(
                core::slice::from_raw_parts(reused.as_ptr().cast::<u8>(), block_size)
                    .iter()
                    .all(|&b| b == 0)
            );
            // Free again so the page is empty, then zero-reset it explicitly.
            let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, SentinelZeroBackend>(
                &mut alloc,
                reused.as_ptr(),
                page,
                seg,
                page_idx,
            );
            // Move the empty page off `active_pages` before resetting it so
            // `push_empty_page` clears the dirty zero bit prior to zero-reset,
            // and `alloc_cold` reactivates it through `setup_and_activate_page_dynamic`.
            alloc.unlink_page(page, class);
            alloc.push_empty_page(core::ptr::NonNull::new_unchecked(page));
            assert_eq!(
                reset_empty_pages_in_segment::<SentinelZeroBackend>(
                    seg,
                    Some(1_u32 << page_idx),
                    true,
                ),
                1
            );
            assert_ne!((*seg).page_reset_mask & (1_u32 << page_idx), 0);
            assert_ne!((*seg).page_zeroed_mask & (1_u32 << page_idx), 0);
            assert!(ZERO_RESET_CALLS.load(Ordering::Relaxed) >= 1);

            // Reactivate the zero-reset page; it must clear reset_mask and stay CleanAll.
            let (after_reset, z_reset) = alloc
                .alloc_cold_skip_head_reclaim_with_zero_state::<StandardPolicy>(
                    class,
                    false,
                    core::ptr::null_mut(),
                );
            assert!(!after_reset.is_null());
            assert_eq!(z_reset, BlockZeroState::CleanAll);
            assert_eq!((*seg).page_reset_mask & (1_u32 << page_idx), 0);
            apply_zero_state(after_reset, block_size, z_reset);
            assert!(
                core::slice::from_raw_parts(after_reset, block_size)
                    .iter()
                    .all(|&b| b == 0x5A)
            );
            let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, SentinelZeroBackend>(
                &mut alloc,
                after_reset.cast(),
                page,
                seg,
                page_idx,
            );
        }
        alloc.reclaim_owned_segments();
    }

    // 2. SecurePolicy: fresh page yields CleanExceptFreeHeader, skipping bytes
    //    past FREE_LIST_HEADER_BYTES; after any free, zeroed mask clears -> Dirty.
    {
        let mut alloc = ThreadAllocator::<SentinelZeroBackend>::new();
        // SAFETY: `alloc` is live and `class` is valid.
        let (first, z1) = unsafe {
            alloc.alloc_cold_skip_head_reclaim_with_zero_state::<SecurePolicy>(
                class,
                false,
                core::ptr::null_mut(),
            )
        };
        assert!(!first.is_null());
        assert_eq!(z1, BlockZeroState::CleanExceptFreeHeader);
        let page = alloc.active_pages[class].expect("active page").as_ptr();
        // SAFETY: `page` is live and owned by `alloc`.
        let seg = unsafe { Page::parent_segment_of(page) };
        let page_idx = unsafe { (*page).index_in_segment() };

        // SAFETY: `first` covers `block_size` writable bytes.
        unsafe {
            apply_zero_state(first, block_size, z1);
            let bytes = core::slice::from_raw_parts(first, block_size);
            let hdr = Block::FREE_LIST_HEADER_BYTES;
            assert!(bytes[..hdr].iter().all(|&b| b == 0));
            assert!(bytes[hdr..].iter().all(|&b| b == 0x5A));

            let _ = crate::free::do_local_free_internal_policy::<SecurePolicy, SentinelZeroBackend>(
                &mut alloc,
                first.cast(),
                page,
                seg,
                page_idx,
            );
            assert_eq!(
                (*seg).page_zeroed_mask & (1_u32 << page_idx),
                0,
                "freeing any block on a randomized page must clear page_zeroed_mask"
            );
            let (next, z_after_free) =
                try_allocate_page_local_with_zero_state::<SecurePolicy>(page)
                    .expect("block available after free");
            assert_eq!(z_after_free, BlockZeroState::Dirty);
            let _ = crate::free::do_local_free_internal_policy::<SecurePolicy, SentinelZeroBackend>(
                &mut alloc,
                next.as_ptr(),
                page,
                seg,
                page_idx,
            );
        }
        alloc.reclaim_owned_segments();
    }

    // 3. NonZeroFreshBackend always reports Dirty.
    {
        let mut alloc = ThreadAllocator::<NonZeroFreshBackend>::new();
        // SAFETY: `alloc` is live and `class` is valid.
        let (ptr, z) = unsafe {
            alloc.alloc_cold_skip_head_reclaim_with_zero_state::<StandardPolicy>(
                class,
                false,
                core::ptr::null_mut(),
            )
        };
        assert!(!ptr.is_null());
        assert_eq!(z, BlockZeroState::Dirty);
        let page = alloc.active_pages[class].expect("active page").as_ptr();
        // SAFETY: `ptr` was allocated from `page` in `seg`.
        unsafe {
            let seg = Page::parent_segment_of(page);
            let page_idx = (*page).index_in_segment();
            let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, NonZeroFreshBackend>(
                &mut alloc,
                ptr.cast(),
                page,
                seg,
                page_idx,
            );
        }
        alloc.reclaim_owned_segments();
    }

    // SAFETY: drain mock pools so Miri reports zero leaks.
    unsafe {
        purge_segment_pool::<SentinelZeroBackend>();
        purge_segment_pool::<NonZeroFreshBackend>();
    }
}

#[test]
fn periodic_sweep_resets_idle_empty_pages_and_preserves_survivor() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    let _restore = RestoreOptions(get_options());
    set_options(
        MnemosyneOptions::default()
            .with_allow_thp(ThpMode::Never)
            .with_minimal_purge_size(ALLOC_PAGE_BYTES)
            .with_max_retained_segments(0),
    );
    // SAFETY: test lock held.
    unsafe { purge_segment_pool::<SentinelZeroBackend>() };
    ZERO_RESET_CALLS.store(0, Ordering::Relaxed);

    let survivor_class = size_to_class(16).expect("16B class");
    let big_class = size_to_class(16 * 1024).expect("16KiB class");
    let blocks_per_page = class_to_max_blocks(big_class);

    let mut alloc = ThreadAllocator::<SentinelZeroBackend>::new();
    // SAFETY: allocate one 16B survivor on page 1, fill pages 2..6, free them.
    unsafe {
        let survivor = alloc.alloc_class::<StandardPolicy>(survivor_class);
        assert!(!survivor.is_null());
        survivor.write_bytes(0xAB, 16);

        let mut temps = std::vec::Vec::new();
        for _ in 0..(4 * blocks_per_page) {
            let p = alloc.alloc_class::<StandardPolicy>(big_class);
            assert!(!p.is_null());
            p.write_bytes(0x33, 64);
            temps.push(p);
        }
        for p in temps {
            let (seg, idx) = mnemosyne_core::types::locate_segment(p);
            let pg = Page::page_in_segment(seg, idx);
            let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, SentinelZeroBackend>(
                &mut alloc,
                p.cast(),
                pg,
                seg,
                idx,
            );
        }

        let seg = alloc.owned_segments_head;
        assert!(!seg.is_null());
        alloc.periodic_defragmentation_sweep();

        assert!(
            ZERO_RESET_CALLS.load(Ordering::Relaxed) >= 1,
            "idle sweep must reset emptied pages even on the retained segment"
        );
        // Page 1 survivor must be untouched and intact.
        assert_eq!((*seg).page_reset_mask & (1_u32 << 1), 0);
        assert!(
            core::slice::from_raw_parts(survivor, 16)
                .iter()
                .all(|&b| b == 0xAB)
        );
        let reset_pages = ((*seg).page_reset_mask & !1_u32).count_ones();
        assert!(
            reset_pages >= 3,
            "expected at least 3 reset empty pages, got {reset_pages}"
        );
        assert!((*seg).page_reset_mask.count_ones() <= (PAGES_PER_SEGMENT - 1) as u32);
        let (surv_seg, surv_idx) = mnemosyne_core::types::locate_segment(survivor);
        let surv_pg = Page::page_in_segment(surv_seg, surv_idx);
        let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, SentinelZeroBackend>(
            &mut alloc,
            survivor.cast(),
            surv_pg,
            surv_seg,
            surv_idx,
        );
    }

    alloc.reclaim_owned_segments();
    // SAFETY: drain mock pool cleanly for Miri.
    unsafe { purge_segment_pool::<SentinelZeroBackend>() };
}

#[test]
fn standard_free_clears_zeroed_mask_before_shared_slot_secure_alloc() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    let _restore = RestoreOptions(get_options());
    set_options(
        MnemosyneOptions::default()
            .with_allow_thp(ThpMode::Never)
            .with_minimal_purge_size(ALLOC_PAGE_BYTES)
            .with_max_retained_segments(0),
    );
    // SAFETY: test lock held.
    unsafe { purge_segment_pool::<SentinelZeroBackend>() };

    let class = size_to_class(64).expect("64B class exists");
    let block_size = 64usize;
    let mut alloc = ThreadAllocator::<SentinelZeroBackend>::new();
    // SAFETY: `alloc` is live and `class` is valid; StandardPolicy and
    // SecurePolicy share the `!ENABLE_FREE_LIST_ENCRYPTION` allocator slot.
    unsafe {
        let (p1, z1) = alloc.alloc_cold_skip_head_reclaim_with_zero_state::<StandardPolicy>(
            class,
            false,
            core::ptr::null_mut(),
        );
        let (p2, _) = alloc.alloc_cold_skip_head_reclaim_with_zero_state::<StandardPolicy>(
            class,
            false,
            core::ptr::null_mut(),
        );
        assert_eq!(z1, BlockZeroState::CleanAll);
        p1.write_bytes(0xDE, block_size);

        let (seg, page_idx) = mnemosyne_core::types::locate_segment(p1);
        let page = Page::page_in_segment(seg, page_idx);
        let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, SentinelZeroBackend>(
            &mut alloc,
            p1.cast(),
            page,
            seg,
            page_idx,
        );
        assert_eq!(
            (*seg).page_zeroed_mask & (1_u32 << page_idx),
            0,
            "StandardPolicy free must clear page_zeroed_mask"
        );

        let (p3, z3) = alloc.alloc_cold_skip_head_reclaim_with_zero_state::<SecurePolicy>(
            class,
            false,
            core::ptr::null_mut(),
        );
        assert_eq!(z3, BlockZeroState::Dirty);
        apply_zero_state(p3, block_size, z3);
        assert!(
            core::slice::from_raw_parts(p3, block_size)
                .iter()
                .all(|&b| b == 0)
        );

        for p in [p2, p3] {
            let (s, i) = mnemosyne_core::types::locate_segment(p);
            let pg = Page::page_in_segment(s, i);
            let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, SentinelZeroBackend>(
                &mut alloc,
                p.cast(),
                pg,
                s,
                i,
            );
        }
    }
    alloc.reclaim_owned_segments();
    // SAFETY: drain mock pool cleanly for Miri.
    unsafe { purge_segment_pool::<SentinelZeroBackend>() };
}

#[test]
fn remote_free_reclaim_clears_zeroed_mask_on_partial_bump_page() {
    let _guard = crate::local_alloc::TEST_LOCK.acquire();
    let _restore = RestoreOptions(get_options());
    set_options(
        MnemosyneOptions::default()
            .with_allow_thp(ThpMode::Never)
            .with_minimal_purge_size(ALLOC_PAGE_BYTES)
            .with_max_retained_segments(0),
    );
    // SAFETY: test lock held.
    unsafe { purge_segment_pool::<SentinelZeroBackend>() };

    let class = size_to_class(64).expect("64B class exists");
    let block_size = 64usize;
    let mut alloc = ThreadAllocator::<SentinelZeroBackend>::new();
    // SAFETY: allocate two blocks on a fresh bump page, push them onto
    // `thread_free` to simulate remote frees, and reclaim via `Page`.
    unsafe {
        let (p1, z1) = alloc.alloc_cold_skip_head_reclaim_with_zero_state::<StandardPolicy>(
            class,
            false,
            core::ptr::null_mut(),
        );
        let (p2, _) = alloc.alloc_cold_skip_head_reclaim_with_zero_state::<StandardPolicy>(
            class,
            false,
            core::ptr::null_mut(),
        );
        assert_eq!(z1, BlockZeroState::CleanAll);
        p1.write_bytes(0xCC, block_size);
        p2.write_bytes(0xCC, block_size);

        let (seg, page_idx) = mnemosyne_core::types::locate_segment(p1);
        let page = Page::page_in_segment(seg, page_idx);
        (*page)
            .thread_free
            .push::<StandardPolicy>(core::ptr::NonNull::new_unchecked(p1.cast()));
        (*page)
            .thread_free
            .push::<StandardPolicy>(core::ptr::NonNull::new_unchecked(p2.cast()));
        let reclaimed = Page::reclaim_thread_free_in_segment(seg, page_idx, false, false);
        assert_eq!(reclaimed, 2);
        assert_eq!(
            (*seg).page_zeroed_mask & (1_u32 << page_idx),
            0,
            "remote reclaim must clear page_zeroed_mask even when bump range is not exhausted"
        );
        assert_eq!((*page).alloc_count, 0);

        // Moving to empty_pages without resetting must keep zero_state == Dirty.
        alloc.unlink_page(page, class);
        alloc.push_empty_page(core::ptr::NonNull::new_unchecked(page));
        let (p3, z3) = alloc.alloc_cold_skip_head_reclaim_with_zero_state::<StandardPolicy>(
            class,
            false,
            core::ptr::null_mut(),
        );
        assert_eq!(z3, BlockZeroState::Dirty);
        let (s, i) = mnemosyne_core::types::locate_segment(p3);
        let pg = Page::page_in_segment(s, i);
        let _ = crate::free::do_local_free_internal_policy::<StandardPolicy, SentinelZeroBackend>(
            &mut alloc,
            p3.cast(),
            pg,
            s,
            i,
        );
    }
    alloc.reclaim_owned_segments();
    // SAFETY: drain mock pool cleanly for Miri.
    unsafe { purge_segment_pool::<SentinelZeroBackend>() };
}
