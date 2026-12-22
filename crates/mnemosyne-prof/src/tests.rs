use std::sync::{Mutex, MutexGuard};

/// Serialize unit tests that access process-wide configuration or sample state.
pub(crate) fn lock_profiler_state() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn sample_metadata_stores_fixed_stack_id() {
    assert_eq!(
        core::mem::size_of::<crate::sampler::Sample>(),
        core::mem::size_of::<usize>() * 2,
        "sample metadata must store size plus fixed-width stack identity only"
    );
}

/// Regression test: a block sampled under the leak detector and freed after
/// `disable_leak_detector()` must still be evicted — otherwise a later
/// `dump_leaks` falsely reports it and the pointer's shard remains occupied.
#[test]
fn free_after_leak_detector_disable_drains_resident_samples() {
    let _guard = lock_profiler_state();
    crate::control::reset_profiler_state();
    crate::enable_leak_detector();

    // `on_alloc`/`on_free` treat the pointer as an opaque map key and never
    // dereference it, so a synthetic address keeps this test independent of
    // the real allocator.
    let ptr = 0x0006_4000_usize as *mut u8;
    crate::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(256));
    assert!(
        crate::sampler::has_active_sample_for(ptr as usize),
        "leak detector must record the allocation as a resident sample"
    );

    crate::disable_leak_detector();
    crate::on_free(
        ptr,
        mnemosyne_core::FreedExtent::Block(mnemosyne_core::BlockBytes::new(256)),
    );
    assert!(
        !crate::sampler::has_active_sample_for(ptr as usize),
        "a free after disabling the leak detector must drain the resident sample"
    );

    let path = std::env::temp_dir().join(format!(
        "mnemosyne_prof_drain_test_{}.txt",
        std::process::id()
    ));
    let path_str = path
        .to_str()
        .expect("temporary leak-report path must be valid UTF-8");
    let leaks = crate::dump_leaks(path_str).expect("dump_leaks must succeed on a writable path");
    assert_eq!(
        leaks, 0,
        "a block freed after leak-detector disable must not be reported as a leak"
    );
    let _ = std::fs::remove_file(&path);

    crate::control::reset_profiler_state();
}

/// Regression test: the leak detector must track every allocation even when
/// this thread carries a large residual `bytes_until_sample` budget from a
/// prior profiling session. An inverted flag in `on_alloc` previously let the
/// stale budget's fast skip hide allocations from leak tracking.
#[test]
fn leak_detector_tracks_allocations_despite_stale_sampling_budget() {
    let _guard = lock_profiler_state();
    crate::control::reset_profiler_state();

    // Seed this thread's sampling budget: one sampled allocation under a 1 GiB
    // Poisson interval leaves `bytes_until_sample` ≈ 1 GiB (the probability of
    // an exponential draw below the 64-byte probe is ~6e-8, i.e. negligible).
    crate::enable_profiling(mnemosyne_core::SampleInterval::new(1 << 30));
    let warm = 0x0007_0000_usize as *mut u8;
    crate::on_alloc(warm, mnemosyne_core::RequestedBytes::new(64));
    crate::on_free(
        warm,
        mnemosyne_core::FreedExtent::Block(mnemosyne_core::BlockBytes::new(64)),
    );
    crate::disable_profiling();

    crate::enable_leak_detector();
    let ptr = 0x0007_4000_usize as *mut u8;
    crate::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(64));
    assert!(
        crate::sampler::has_active_sample_for(ptr as usize),
        "leak detector must track an allocation despite a stale sampling budget"
    );
    crate::on_free(
        ptr,
        mnemosyne_core::FreedExtent::Block(mnemosyne_core::BlockBytes::new(64)),
    );
    assert!(!crate::sampler::has_active_sample_for(ptr as usize));

    crate::control::reset_profiler_state();
}

/// Regression test (`MN-PROF-MIRI-FRAMES`): resolving a live sample's frames in
/// `dump_leaks` and `dump_profile` must keep the provenance `backtrace::trace`
/// returned instead of reconstructing `*mut c_void` from `usize`.
#[test]
fn dump_leaks_and_dump_profile_preserve_frame_provenance() {
    let _guard = lock_profiler_state();
    crate::control::reset_profiler_state();
    crate::enable_leak_detector();

    let ptr = core::ptr::without_provenance_mut(0x0008_0000);
    crate::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(128));
    assert!(
        crate::sampler::has_active_sample_for(ptr.addr()),
        "leak detector must record the live allocation before dumping"
    );

    let pid = std::process::id();
    let leaks_path = std::env::temp_dir().join(format!("mnemosyne_prof_miri_leaks_{pid}.txt"));
    let profile_path = std::env::temp_dir().join(format!("mnemosyne_prof_miri_profile_{pid}.txt"));
    let leaks_str = leaks_path
        .to_str()
        .expect("temporary leak-report path must be valid UTF-8");
    let profile_str = profile_path
        .to_str()
        .expect("temporary profile path must be valid UTF-8");

    let leaks_result = crate::dump_leaks(leaks_str);
    let profile_result = crate::dump_profile(profile_str);
    let leaks_content = std::fs::read_to_string(&leaks_path);
    let profile_content = std::fs::read_to_string(&profile_path);
    let _ = std::fs::remove_file(&leaks_path);
    let _ = std::fs::remove_file(&profile_path);

    crate::on_free(
        ptr,
        mnemosyne_core::FreedExtent::Block(mnemosyne_core::BlockBytes::new(128)),
    );
    crate::control::reset_profiler_state();

    let leaks = leaks_result.expect("dump_leaks must succeed on a writable path");
    assert!(
        leaks >= 1,
        "expected at least one live leak record (got {leaks})"
    );
    profile_result.expect("dump_profile must succeed on a writable path");

    let leaks_text = leaks_content.expect("leak report must be readable");
    assert!(
        leaks_text.contains("Leak of 128 bytes"),
        "leak report missing expected allocation record: {leaks_text}"
    );
    let profile_text = profile_content.expect("profile report must be readable");
    assert!(
        !profile_text.is_empty(),
        "profile report must not be empty for a live sampled allocation"
    );
}

#[test]
fn reset_inside_alloc_callback_invalidates_the_outer_sample() {
    unsafe extern "C" fn reset(_: *mut core::ffi::c_void, _: usize) {
        crate::control::reset_profiler_state();
        crate::enable_leak_detector();
    }

    let _lock = lock_profiler_state();
    crate::control::reset_profiler_state();
    crate::enable_leak_detector();
    crate::register_alloc_hook(Some(reset));
    let ptr = core::ptr::without_provenance_mut(0x4000);
    crate::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(64));
    assert!(!crate::has_free_work(ptr.addr()));
    crate::on_alloc(ptr, mnemosyne_core::RequestedBytes::new(64));
    assert!(crate::has_free_work(ptr.addr()));
    crate::control::reset_profiler_state();
}

#[test]
fn free_callback_spanning_reset_cannot_remove_a_reused_address() {
    use mnemosyne_core::{BlockBytes, FreedExtent, RequestedBytes};
    use std::sync::{Barrier, LazyLock};

    static PAUSE: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(2));
    unsafe extern "C" fn pause(_: *mut core::ffi::c_void, _: usize) {
        PAUSE.wait();
        PAUSE.wait();
    }

    let _lock = lock_profiler_state();
    crate::control::reset_profiler_state();
    crate::enable_leak_detector();
    crate::register_free_hook(Some(pause));
    let ptr = core::ptr::without_provenance_mut(0x8000);
    crate::on_alloc(ptr, RequestedBytes::new(64));
    let worker = std::thread::spawn(|| {
        let ptr = core::ptr::without_provenance_mut(0x8000);
        crate::on_free(ptr, FreedExtent::Block(BlockBytes::new(64)));
    });
    PAUSE.wait();
    crate::control::reset_profiler_state();
    crate::enable_leak_detector();
    crate::on_alloc(ptr, RequestedBytes::new(128));
    PAUSE.wait();
    worker.join().expect("free callback must finish");
    assert!(crate::has_free_work(ptr.addr()));
    crate::on_free(ptr, FreedExtent::Block(BlockBytes::new(128)));
    assert!(!crate::has_free_work(ptr.addr()));
    crate::control::reset_profiler_state();
}

#[test]
fn free_only_and_sampling_transitions_preserve_alloc_callbacks() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    use mnemosyne_core::{RequestedBytes, SampleInterval};

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count(_: *mut core::ffi::c_void, _: usize) {
        CALLS.fetch_add(1, Ordering::Relaxed);
    }

    let _lock = lock_profiler_state();
    crate::control::reset_profiler_state();
    crate::register_free_hook(Some(count));
    assert!(crate::is_active());
    let ptr = core::ptr::without_provenance_mut(0x4000);
    crate::on_alloc(ptr, RequestedBytes::new(64));
    assert_eq!(CALLS.load(Ordering::Relaxed), 0);
    crate::enable_profiling(SampleInterval::new(1024));
    assert!(!crate::tls::debit_sampling_budget(1));
    crate::tls::set_sampling_budget(128);
    crate::on_alloc(core::ptr::null_mut(), RequestedBytes::new(64));
    assert!(crate::tls::debit_sampling_budget(64));
    crate::tls::set_sampling_budget(4096);
    crate::register_alloc_hook(Some(count));
    crate::on_alloc(ptr, RequestedBytes::new(64));
    assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    crate::register_alloc_hook(None);
    crate::on_alloc(ptr, RequestedBytes::new(64));
    assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    crate::disable_profiling();
    assert!(crate::is_active());
    crate::register_free_hook(None);
    assert!(!crate::is_active());
    crate::control::reset_profiler_state();
}
