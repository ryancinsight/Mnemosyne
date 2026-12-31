use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use mnemosyne::{
    StandardPolicy, disable_profiling, dump_profile, enable_profiling, register_alloc_hook,
    register_free_hook,
};
use mnemosyne_backend::MemoryBackendWrapper as Backend;
use mnemosyne_heap::scope;
use mnemosyne_local::test_hooks::reset_options_for_testing;
use mnemosyne_local::{thread_alloc, thread_free};
use std::sync::Mutex;

static TEST_LOCK: Mutex<()> = Mutex::new(());

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);

struct ProfilerResetGuard;

impl ProfilerResetGuard {
    fn new() -> Self {
        reset_options_for_testing();
        mnemosyne_prof::test_hooks::reset_profiler_for_testing();
        Self
    }
}

impl Drop for ProfilerResetGuard {
    fn drop(&mut self) {
        register_alloc_hook(None);
        register_free_hook(None);
        disable_profiling();
        mnemosyne_prof::disable_leak_detector();
        mnemosyne_prof::test_hooks::reset_profiler_for_testing();
    }
}

struct ThreadAllocation {
    ptr: *mut u8,
}

impl ThreadAllocation {
    unsafe fn new(size: usize, align: usize) -> Self {
        let ptr = unsafe { thread_alloc::<StandardPolicy, Backend>(size, align) };
        assert!(
            !ptr.is_null(),
            "thread allocation returned null for size {size} align {align}"
        );
        Self { ptr }
    }

    unsafe fn free_now(mut self) {
        let ptr = core::mem::replace(&mut self.ptr, core::ptr::null_mut());
        if !ptr.is_null() {
            unsafe { thread_free::<StandardPolicy, Backend>(ptr) };
        }
    }
}

impl Drop for ThreadAllocation {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { thread_free::<StandardPolicy, Backend>(self.ptr) };
            self.ptr = core::ptr::null_mut();
        }
    }
}

unsafe extern "C" fn custom_alloc_hook(ptr: *mut core::ffi::c_void, size: usize) {
    if !ptr.is_null() && size > 0 {
        ALLOC_COUNT.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn custom_free_hook(ptr: *mut core::ffi::c_void, size: usize) {
    if !ptr.is_null() && size > 0 {
        FREE_COUNT.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn test_custom_trace_hooks() {
    let _guard = TEST_LOCK
        .lock()
        .expect("profiler integration test lock was poisoned");
    let _profiler_guard = ProfilerResetGuard::new();
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    FREE_COUNT.store(0, Ordering::SeqCst);

    register_alloc_hook(Some(custom_alloc_hook));
    register_free_hook(Some(custom_free_hook));

    // Test global allocation
    let ptr = unsafe { ThreadAllocation::new(32, 16) };
    assert_eq!(ALLOC_COUNT.load(Ordering::SeqCst), 1);
    unsafe { ptr.free_now() };
    assert_eq!(FREE_COUNT.load(Ordering::SeqCst), 1);

    // Test heap allocation
    let layout = std::alloc::Layout::from_size_align(64, 8)
        .expect("64-byte allocation with 8-byte alignment is a valid Layout");
    scope::<StandardPolicy, Backend, _, _>(|heap, mut token| {
        let block = heap
            .alloc(&token, layout)
            .expect("profiled heap allocation failed");
        assert_eq!(ALLOC_COUNT.load(Ordering::SeqCst), 2);
        heap.free_uninit(&mut token, block);
    });
    assert_eq!(FREE_COUNT.load(Ordering::SeqCst), 2);
}

#[test]
#[inline(never)]
fn test_poisson_sampler_and_dump_profile() {
    let _guard = TEST_LOCK
        .lock()
        .expect("profiler integration test lock was poisoned");
    let _profiler_guard = ProfilerResetGuard::new();

    // Enable profiling with a small interval (e.g. 100 bytes) so we get samples quickly
    enable_profiling(mnemosyne_core::SampleInterval::new(100));

    // Do some allocations
    let mut ptrs = Vec::new();
    for _ in 0..10 {
        ptrs.push(unsafe { ThreadAllocation::new(50, 8) });
    }

    // Dump profile
    let temp_dir = std::env::temp_dir();
    let prof_path = temp_dir.join("mnemosyne_test.prof");
    let prof_path_str = prof_path
        .to_str()
        .expect("temporary profile path must be valid UTF-8");

    let res = dump_profile(prof_path_str);
    assert!(res.is_ok(), "dump_profile failed: {:?}", res.err());

    // Read the dumped profile
    let content =
        std::fs::read_to_string(prof_path_str).expect("failed to read profiler output file");
    println!("Dumped Profile Content:\n{}", content);

    // Verify it contains entries (should contain symbol stacks) and size counts
    assert!(!content.is_empty(), "Profile should not be empty");
    assert!(
        content.lines().any(|line| {
            line.rsplit_once(' ').is_some_and(|(stack, bytes)| {
                !stack.is_empty() && bytes.parse::<u64>().is_ok_and(|n| n > 0)
            })
        }),
        "Profile must contain at least one `<stack> <positive bytes>` entry: {}",
        content
    );
    // Workspace `[profile.release]` sets `strip = "symbols"` and `debug = false`,
    // so symbol names are only resolvable in debug-assert/unstripped builds.
    #[cfg(debug_assertions)]
    assert!(
        content.contains("test_poisson_sampler_and_dump_profile"),
        "Profile must contain current test function name in stack"
    );

    let _ = std::fs::remove_file(prof_path);
}

static RECURSIVE_ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn reentrant_alloc_hook(ptr: *mut core::ffi::c_void, size: usize) {
    if !ptr.is_null() && size > 0 {
        RECURSIVE_ALLOC_COUNT.fetch_add(1, Ordering::SeqCst);
        // Trigger a recursive allocation inside the hook!
        unsafe {
            let nested = thread_alloc::<StandardPolicy, Backend>(16, 8);
            if !nested.is_null() {
                thread_free::<StandardPolicy, Backend>(nested);
            }
        }
    }
}

#[test]
fn test_reentrancy_protection() {
    let _guard = TEST_LOCK
        .lock()
        .expect("profiler integration test lock was poisoned");
    let _profiler_guard = ProfilerResetGuard::new();
    RECURSIVE_ALLOC_COUNT.store(0, Ordering::SeqCst);

    register_alloc_hook(Some(reentrant_alloc_hook));

    unsafe {
        let ptr = ThreadAllocation::new(32, 16);
        ptr.free_now();
    }

    // The hook should be called for the primary allocation.
    // The nested allocation inside the hook should be executed but its hook execution must be bypassed
    // by the re-entrancy guard to avoid infinite recursion / stack overflow.
    // Therefore, RECURSIVE_ALLOC_COUNT should be exactly 1!
    assert_eq!(
        RECURSIVE_ALLOC_COUNT.load(Ordering::SeqCst),
        1,
        "Re-entrancy guard failed to prevent recursive hook execution"
    );
}

#[inline(never)]
unsafe fn do_leak_alloc() -> ThreadAllocation {
    unsafe { ThreadAllocation::new(128, 8) }
}

#[test]
fn test_leak_detector_and_dump_leaks() {
    let _guard = TEST_LOCK
        .lock()
        .expect("profiler integration test lock was poisoned");
    let _profiler_guard = ProfilerResetGuard::new();

    // Enable the leak detector
    mnemosyne_prof::enable_leak_detector();
    assert!(mnemosyne_prof::is_leak_detector_enabled());

    // Do some allocations
    let ptr1 = unsafe { ThreadAllocation::new(64, 8) };
    let _ptr2 = unsafe { do_leak_alloc() };

    // Free one allocation, keep the other as a leak
    unsafe { ptr1.free_now() };

    // Dump leaks
    let temp_dir = std::env::temp_dir();
    let leak_path = temp_dir.join("mnemosyne_leaks_test.txt");
    let leak_path_str = leak_path
        .to_str()
        .expect("temporary leak-report path must be valid UTF-8");

    let leak_count_res = mnemosyne_prof::dump_leaks(leak_path_str);
    assert!(
        leak_count_res.is_ok(),
        "dump_leaks failed: {:?}",
        leak_count_res.err()
    );
    let leak_count = leak_count_res.expect("dump_leaks failed after positive status check");

    // Verify report details
    assert_eq!(
        leak_count, 1,
        "expected exactly 1 leak, found {}",
        leak_count
    );

    let content =
        std::fs::read_to_string(leak_path_str).expect("failed to read leak report output file");
    println!("Leak Report Content:\n{}", content);

    assert!(
        content.contains("Mnemosyne Leak Report:"),
        "Report header missing"
    );
    assert!(
        content.contains("Leak of 128 bytes"),
        "Leak size missing or incorrect"
    );
    assert!(
        content.contains("  #0: "),
        "Leak report missing frame #0: {}",
        content
    );
    // Workspace `[profile.release]` sets `strip = "symbols"` and `debug = false`,
    // so symbol names are only resolvable in debug-assert/unstripped builds.
    #[cfg(debug_assertions)]
    assert!(
        content.contains("do_leak_alloc"),
        "Stack trace missing the test function symbol: {}",
        content
    );

    let _ = std::fs::remove_file(leak_path);
}

fn report_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("mnemosyne_{name}_{}.txt", std::process::id()))
}

#[expect(
    clippy::expect_used,
    reason = "test helper: a failed snapshot fails the test"
)]
fn read_leak_count(path: &std::path::Path) -> usize {
    mnemosyne_prof::dump_leaks(path.to_str().expect("UTF-8 temporary path"))
        .expect("write leak snapshot")
}

static NESTED_FREE: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static NESTED_HOOK_CALLS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn free_tracked_from_callback(_: *mut core::ffi::c_void, _: usize) {
    NESTED_HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let ptr = NESTED_FREE.swap(core::ptr::null_mut(), Ordering::Relaxed);
    if !ptr.is_null() {
        // SAFETY: The test transferred ownership of this live block to the hook.
        unsafe { thread_free::<StandardPolicy, Backend>(ptr) };
    }
}

#[test]
fn nested_free_retires_a_tracked_block_without_calling_the_hook_again() {
    let _lock = TEST_LOCK.lock().expect("profiler test lock");
    let _reset = ProfilerResetGuard::new();
    mnemosyne_prof::enable_leak_detector();
    let path = report_path("nested_free");
    // SAFETY: These are supported sizes and alignments, with a free below.
    let (outer, mut nested) =
        unsafe { (ThreadAllocation::new(32, 16), ThreadAllocation::new(32, 16)) };
    assert_eq!(read_leak_count(&path), 2);
    NESTED_FREE.store(
        core::mem::replace(&mut nested.ptr, core::ptr::null_mut()),
        Ordering::Relaxed,
    );
    NESTED_HOOK_CALLS.store(0, Ordering::Relaxed);
    register_free_hook(Some(free_tracked_from_callback));
    // SAFETY: The wrapper owns the outer allocation.
    unsafe { outer.free_now() };
    register_free_hook(None);
    assert_eq!(NESTED_HOOK_CALLS.load(Ordering::Relaxed), 1);
    assert_eq!(read_leak_count(&path), 0);
    std::fs::remove_file(path).expect("clean up leak snapshot");
}

#[test]
fn empty_dump_replaces_previous_records_and_reports_path_errors() {
    let _lock = TEST_LOCK.lock().expect("profiler test lock");
    let _reset = ProfilerResetGuard::new();
    mnemosyne_prof::enable_leak_detector();
    let path = report_path("overwritten_leaks");
    // SAFETY: This is a supported size and alignment, with a free below.
    let allocation = unsafe { ThreadAllocation::new(32, 16) };
    assert_eq!(read_leak_count(&path), 1);
    // SAFETY: The wrapper owns the allocation.
    unsafe { allocation.free_now() };
    assert_eq!(read_leak_count(&path), 0);
    let content = std::fs::read_to_string(&path).expect("read empty snapshot");
    assert!(!content.contains("Leak of"));
    let invalid = path.join("child");
    assert!(mnemosyne_prof::dump_leaks(invalid.to_str().expect("UTF-8 temporary path")).is_err());
    std::fs::remove_file(path).expect("clean up leak snapshot");
}

#[test]
fn interval_changes_replace_a_warm_budget_on_the_allocating_thread() {
    let _lock = TEST_LOCK.lock().expect("profiler test lock");
    let _reset = ProfilerResetGuard::new();
    let path = report_path("new_sampling_epoch");
    for remote in [false, true] {
        enable_profiling(mnemosyne_core::SampleInterval::new(1 << 30));
        std::thread::scope(|scope| {
            let (warm_send, warm_recv) = std::sync::mpsc::sync_channel(0);
            let (resume_send, resume_recv) = std::sync::mpsc::sync_channel(0);
            let path = &path;
            let worker = scope.spawn(move || {
                // SAFETY: Both allocations have valid layouts and are freed here.
                unsafe { ThreadAllocation::new(64, 16).free_now() };
                warm_send.send(()).expect("signal warm sampling budget");
                resume_recv.recv().expect("resume after reconfiguration");
                if !remote {
                    enable_profiling(mnemosyne_core::SampleInterval::new(1));
                }
                let probe = unsafe { ThreadAllocation::new(64, 16) };
                assert_eq!(read_leak_count(path), 1);
                unsafe { probe.free_now() };
            });
            warm_recv.recv().expect("wait for warm sampling budget");
            if remote {
                enable_profiling(mnemosyne_core::SampleInterval::new(1));
            }
            resume_send.send(()).expect("release sampling worker");
            worker.join().expect("sampling worker passed");
        });
    }
    std::fs::remove_file(path).expect("clean up leak snapshot");
}

#[test]
fn reentrant_leak_dump_returns_would_block_without_touching_the_report() {
    use std::io::ErrorKind;
    use std::sync::OnceLock;

    static PATH: OnceLock<String> = OnceLock::new();
    static RESULT: Mutex<Option<std::io::Result<usize>>> = Mutex::new(None);

    unsafe extern "C" fn dump_from_callback(_: *mut core::ffi::c_void, _: usize) {
        let result = mnemosyne_prof::dump_leaks(PATH.get().expect("callback report path"));
        *RESULT.lock().expect("callback report result lock") = Some(result);
    }

    let _lock = TEST_LOCK.lock().expect("profiler test lock");
    let _reset = ProfilerResetGuard::new();
    let path = report_path("callback_leaks");
    let previous_report = "previous leak report";
    std::fs::write(&path, previous_report).expect("write previous report");
    PATH.set(path.to_str().expect("UTF-8 temporary path").to_owned())
        .expect("configure callback report path");
    register_alloc_hook(Some(dump_from_callback));
    // SAFETY: The allocation uses a valid layout and the wrapper frees it.
    let allocation = unsafe { ThreadAllocation::new(32, 16) };
    register_alloc_hook(None);
    drop(allocation);

    let result = RESULT
        .lock()
        .expect("callback report result lock")
        .take()
        .expect("allocation callback ran");
    assert_eq!(
        result.expect_err("reentrant dump").kind(),
        ErrorKind::WouldBlock
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read previous report"),
        previous_report
    );
    assert_eq!(read_leak_count(&path), 0);
    assert!(
        std::fs::read_to_string(&path)
            .expect("read new report")
            .starts_with("Mnemosyne Leak Report:")
    );
    std::fs::remove_file(path).expect("clean up leak snapshot");
}

#[test]
fn free_after_disable_leak_detector_evicts_resident_sample() {
    let _lock = TEST_LOCK.lock().expect("profiler test lock");
    let _reset = ProfilerResetGuard::new();
    let path = report_path("post_disable_evict");

    mnemosyne_prof::enable_leak_detector();
    // SAFETY: The allocation uses a valid layout and the wrapper frees it.
    let allocation = unsafe { ThreadAllocation::new(64, 16) };
    let ptr_addr = allocation.ptr.addr();
    assert!(mnemosyne_prof::has_free_work(ptr_addr));

    mnemosyne_prof::disable_leak_detector();
    assert!(
        !mnemosyne_prof::is_active(),
        "aggregate active flag turns false immediately on disable"
    );
    assert!(
        mnemosyne_prof::has_free_work(ptr_addr),
        "free gate must stay true while a sampled allocation remains resident"
    );
    assert_eq!(read_leak_count(&path), 1);

    drop(allocation);
    assert!(
        !mnemosyne_prof::has_free_work(ptr_addr),
        "free gate must return false once the last resident sample is evicted"
    );
    assert_eq!(read_leak_count(&path), 0);
    std::fs::remove_file(path).expect("clean up leak snapshot");
}

#[test]
fn free_hook_bit_and_sample_interleaving_keeps_has_free_work_coherent() {
    unsafe extern "C" fn noop_free(_: *mut core::ffi::c_void, _: usize) {}

    let _lock = TEST_LOCK.lock().expect("profiler test lock");
    let _reset = ProfilerResetGuard::new();

    register_free_hook(Some(noop_free));
    assert!(mnemosyne_prof::has_free_work(0x2000));
    register_free_hook(None);
    assert!(!mnemosyne_prof::has_free_work(0x2000));

    register_free_hook(Some(noop_free));
    mnemosyne_prof::enable_leak_detector();
    // SAFETY: The allocation uses a valid layout and the wrapper frees it.
    let allocation = unsafe { ThreadAllocation::new(64, 16) };
    let ptr_addr = allocation.ptr.addr();
    assert!(mnemosyne_prof::has_free_work(ptr_addr));

    register_free_hook(None);
    mnemosyne_prof::disable_leak_detector();
    assert!(mnemosyne_prof::has_free_work(ptr_addr));

    drop(allocation);
    assert!(!mnemosyne_prof::has_free_work(ptr_addr));
}

#[test]
fn dump_profile_reentrant_returns_would_block() {
    static REENTRANT_RESULT: std::sync::OnceLock<std::io::ErrorKind> = std::sync::OnceLock::new();

    unsafe extern "C" fn dumping_hook(_: *mut core::ffi::c_void, _: usize) {
        let path = std::env::temp_dir().join("mnemosyne_reentrant_prof_should_not_exist.prof");
        if let Some(path_str) = path.to_str()
            && let Err(err) = dump_profile(path_str)
        {
            let _ = REENTRANT_RESULT.set(err.kind());
        }
    }

    let _lock = TEST_LOCK.lock().expect("profiler test lock");
    let _reset = ProfilerResetGuard::new();
    register_alloc_hook(Some(dumping_hook));
    let allocation = unsafe { ThreadAllocation::new(32, 8) };
    register_alloc_hook(None);
    drop(allocation);

    assert_eq!(
        REENTRANT_RESULT.get().copied(),
        Some(std::io::ErrorKind::WouldBlock)
    );
}
