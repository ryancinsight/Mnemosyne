//! Integration tests for #518: fragmented pinned-survivor per-page RSS drop,
//! background `decay_warm_segments` retention, and M:N multiplexed event-driven
//! maintenance classes.

use mnemosyne_arena::{HasSegmentPool, SEGMENT_MAPPING_SIZE, allocate_segment};
use mnemosyne_backend::MemoryBackendWrapper as Backend;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, MAX_SMALL_ALLOC_SIZE, PAGES_PER_SEGMENT};
use mnemosyne_core::options::{
    MnemosyneOptions, ThpMode, get_options, set_options, store_purge_cadence,
};
use mnemosyne_core::size_class::{class_to_max_blocks, size_to_class};
use mnemosyne_core::{MemoryBackend, ShardWakeMask, SizeClass, StandardPolicy, WakeEvent};
use mnemosyne_decay::{
    FullMaintenanceClass, OrphanSweepClass, PoolDecayClass, decay_step, decay_step_generation,
    init_decay_engine, request_decay_step, run_multiplexed_maintenance, wait_for_decay_shutdown,
    wait_for_decay_step,
};
use mnemosyne_local::{thread_alloc, thread_free};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

static TEST_LOCK: Mutex<()> = Mutex::new(());

struct RestoreOptions(MnemosyneOptions);

impl Drop for RestoreOptions {
    fn drop(&mut self) {
        set_options(self.0);
    }
}

#[cfg(all(target_os = "linux", not(miri)))]
fn resident_page_count(addr: *const u8, len: usize) -> usize {
    unsafe extern "C" {
        fn mincore(addr: *mut core::ffi::c_void, length: usize, vec: *mut u8) -> core::ffi::c_int;
    }
    let os_page = mnemosyne_core::os::os_page_size().unwrap_or(4096);
    let num_pages = len.div_ceil(os_page);
    let mut vec = vec![0_u8; num_pages];
    // SAFETY: `addr..addr+len` is a live mapped range and `vec` holds `num_pages` bytes.
    let rc = unsafe { mincore(addr.cast_mut().cast(), len, vec.as_mut_ptr()) };
    assert_eq!(rc, 0, "mincore failed");
    vec.iter().filter(|&&b| (b & 1) != 0).count()
}

struct SendPtr(*mut u8);
// SAFETY: test-only transfer of a live block to the test thread for freeing.
unsafe impl Send for SendPtr {}

#[test]
fn fragmented_pinned_survivor_orphan_drops_rss_and_preserves_survivor() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreOptions(get_options());
    mnemosyne_local::test_hooks::reset_options_for_testing();
    set_options(
        MnemosyneOptions::default()
            .with_allow_thp(ThpMode::Never)
            .with_minimal_purge_size(ALLOC_PAGE_BYTES),
    );
    decay_step();

    let (survivor_send, seg_send) = thread::spawn(|| {
        // SAFETY: valid requests; `survivor` stays live across thread exit to
        // orphan the segment, while temp blocks dirty pages 2..31 and are freed.
        unsafe {
            let survivor = thread_alloc::<StandardPolicy, Backend>(16, 16);
            assert!(!survivor.is_null());
            survivor.write_bytes(0xCD, 16);

            let (seg, _idx) = mnemosyne_core::types::locate_segment(survivor);
            let big_class = size_to_class(MAX_SMALL_ALLOC_SIZE).expect("max small class");
            let blocks_per_page = class_to_max_blocks(big_class);
            let target_blocks = (PAGES_PER_SEGMENT - 2) * blocks_per_page;
            let mut temps = Vec::with_capacity(target_blocks);
            for _ in 0..target_blocks {
                let p = thread_alloc::<StandardPolicy, Backend>(MAX_SMALL_ALLOC_SIZE, 16);
                assert!(!p.is_null());
                p.write_bytes(0x55, MAX_SMALL_ALLOC_SIZE);
                temps.push(p);
            }
            for p in temps {
                thread_free::<StandardPolicy, Backend>(p);
            }
            (SendPtr(survivor), SendPtr(seg.cast()))
        }
    })
    .join()
    .expect("orphan producer panicked");

    let survivor = survivor_send.0;
    let seg_base = seg_send.0;

    #[cfg(all(target_os = "linux", not(miri)))]
    let empty_region_start = unsafe { seg_base.add(2 * ALLOC_PAGE_BYTES) };
    #[cfg(all(target_os = "linux", not(miri)))]
    let empty_region_len = (PAGES_PER_SEGMENT - 2) * ALLOC_PAGE_BYTES;
    #[cfg(all(target_os = "linux", not(miri)))]
    let resident_before = resident_page_count(empty_region_start, empty_region_len);
    #[cfg(all(target_os = "linux", not(miri)))]
    assert!(
        resident_before > 0,
        "dirty empty pages should be resident before orphan decay"
    );

    let wake = ShardWakeMask::new();
    let _ = wake.signal_event(WakeEvent::OrphanAvailable);
    let report = run_multiplexed_maintenance::<OrphanSweepClass, StandardPolicy>(&wake)
        .expect("OrphanSweepClass must run on OrphanAvailable");
    assert!(report.ran);
    assert!(
        report.pages_reset > 0 || !Backend::SUPPORTS_PAGE_RESET || cfg!(miri),
        "expected empty pages in partially-live orphan to be reset"
    );

    #[cfg(all(target_os = "linux", not(miri)))]
    {
        let resident_after = resident_page_count(empty_region_start, empty_region_len);
        assert!(
            resident_after < resident_before,
            "expected RSS drop on empty pages: before={resident_before}, after={resident_after}"
        );
        assert_eq!(
            resident_after, 0,
            "MADV_DONTNEED under ThpMode::Never must release all empty pages"
        );
    }

    // Surviving 16-byte block on Page 1 must remain intact.
    // SAFETY: `survivor` is still live inside the retained orphan segment.
    unsafe {
        assert!(
            core::slice::from_raw_parts(survivor, 16)
                .iter()
                .all(|&b| b == 0xCD)
        );
        thread_free::<StandardPolicy, Backend>(survivor);
    }
    let _ = seg_base;
    decay_step();
}

#[test]
fn multiplexed_maintenance_classes_preserve_unrelated_events_and_escalate() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreOptions(get_options());
    mnemosyne_local::test_hooks::reset_options_for_testing();
    set_options(MnemosyneOptions::default().with_reservation_arena(false));
    decay_step();

    let wake = ShardWakeMask::new();
    let c0 = SizeClass::from_index(0).expect("class 0 exists");
    assert_eq!(
        run_multiplexed_maintenance::<FullMaintenanceClass, StandardPolicy>(&wake),
        None
    );

    let _ = wake.signal_class(c0);
    let _ = wake.signal_event(WakeEvent::DeviceFenceReady);
    assert_eq!(
        run_multiplexed_maintenance::<PoolDecayClass, StandardPolicy>(&wake),
        None
    );
    assert!(wake.has_pending());

    let seed = |count: usize| {
        let mut segs = Vec::with_capacity(count);
        for _ in 0..count {
            // SAFETY: fresh segment is initialized and exclusively owned.
            segs.push(unsafe { allocate_segment::<Backend>() }.expect("segment alloc"));
        }
        for s in segs {
            // SAFETY: transfers ownership into global segment pool.
            unsafe { Backend::global_segment_pool().push_unbounded(s) };
        }
    };

    seed(5);
    let _ = wake.signal_event(WakeEvent::DecayDue);
    let report = run_multiplexed_maintenance::<PoolDecayClass, StandardPolicy>(&wake)
        .expect("PoolDecayClass must trigger on DecayDue");
    assert!(report.ran);
    assert_eq!(report.reclaimed.get(), SEGMENT_MAPPING_SIZE);
    assert_eq!(Backend::global_segment_pool().retained_count(), 4);

    // Unrelated event and size-class bits must still be armed.
    let _ = wake.signal_event(WakeEvent::DomainPressureHigh);
    let escalated = run_multiplexed_maintenance::<FullMaintenanceClass, StandardPolicy>(&wake)
        .expect("FullMaintenanceClass must escalate on DomainPressureHigh");
    assert!(escalated.ran);
    assert_eq!(escalated.reclaimed.get(), 4 * SEGMENT_MAPPING_SIZE);
    assert_eq!(Backend::global_segment_pool().retained_count(), 0);

    let remaining = wake.take_all();
    assert!(remaining.has_class(c0));
    assert!(remaining.has_event(WakeEvent::DeviceFenceReady));
    assert!(!remaining.has_event(WakeEvent::DecayDue));
    assert!(!remaining.has_event(WakeEvent::DomainPressureHigh));
}

#[test]
fn background_decay_worker_honors_decay_warm_segments() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _restore = RestoreOptions(get_options());
    mnemosyne_local::test_hooks::reset_options_for_testing();
    decay_step();

    let mut segs = Vec::with_capacity(5);
    for _ in 0..5 {
        // SAFETY: fresh initialized segment.
        segs.push(unsafe { allocate_segment::<Backend>() }.expect("segment"));
    }
    for s in segs {
        // SAFETY: ownership transfers to pool.
        unsafe { Backend::global_segment_pool().push_unbounded(s) };
    }

    set_options(
        MnemosyneOptions::default()
            .with_decay_warm_segments(4)
            .with_purge_cadence(Duration::from_millis(5)),
    );
    let gen_before = decay_step_generation();
    init_decay_engine();
    request_decay_step();
    assert!(wait_for_decay_step(
        gen_before,
        if cfg!(miri) {
            Duration::from_mins(2)
        } else {
            Duration::from_secs(5)
        }
    ));
    assert_eq!(
        Backend::global_segment_pool().retained_count(),
        4,
        "background worker must retain decay_warm_segments=4"
    );

    store_purge_cadence(Duration::ZERO);
    init_decay_engine();
    assert!(wait_for_decay_shutdown(if cfg!(miri) {
        Duration::from_mins(2)
    } else {
        Duration::from_secs(5)
    }));
    decay_step();
}
