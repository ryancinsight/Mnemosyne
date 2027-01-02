//! Multithreaded Unix `fork()` quiescence stress test for `mnemosyne-decay`
//! and global segment/orphan/huge pools (#522).

#![cfg(all(unix, not(miri)))]

use core::sync::atomic::{AtomicBool, Ordering};
use mnemosyne_backend::MemoryBackendWrapper as Backend;
use mnemosyne_core::StandardPolicy;
use mnemosyne_core::options::store_purge_cadence;
use mnemosyne_decay::{
    decay_step, decay_step_generation, init_decay_engine, request_decay_step,
    wait_for_decay_shutdown, wait_for_decay_step,
};
use mnemosyne_local::{thread_alloc, thread_free};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

unsafe extern "C" {
    fn fork() -> core::ffi::c_int;
    fn waitpid(
        pid: core::ffi::c_int,
        status: *mut core::ffi::c_int,
        options: core::ffi::c_int,
    ) -> core::ffi::c_int;
    fn _exit(status: core::ffi::c_int) -> !;
}

#[test]
fn multithreaded_fork_with_active_decay_restarts_cleanly_without_deadlock() {
    store_purge_cadence(Duration::from_millis(5));
    init_decay_engine();
    request_decay_step();
    let _ = wait_for_decay_step(0, Duration::from_secs(2));

    let stop = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(std::sync::Barrier::new(5));
    let mut workers = Vec::new();
    for _ in 0..4 {
        let stop = Arc::clone(&stop);
        let ready = Arc::clone(&ready);
        workers.push(thread::spawn(move || {
            let mut signaled_ready = false;
            while !stop.load(Ordering::Relaxed) {
                // SAFETY: valid allocation and matching single free.
                unsafe {
                    let p = thread_alloc::<StandardPolicy, Backend>(128, 16);
                    if !p.is_null() {
                        p.write_bytes(0x5A, 128);
                        thread_free::<StandardPolicy, Backend>(p);
                    }
                }
                if !signaled_ready {
                    signaled_ready = true;
                    ready.wait();
                }
                thread::yield_now();
            }
        }));
    }
    ready.wait();

    for _ in 0..3 {
        // SAFETY: `mnemosyne-decay` registers quiescent `pthread_atfork`
        // handlers; the child allocates, sweeps, restarts decay, and exits via
        // `_exit` without touching parent stdio buffers.
        let pid = unsafe { fork() };
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            let ok = std::panic::catch_unwind(|| {
                // SAFETY: valid small alloc/free inside the forked child.
                unsafe {
                    let p = thread_alloc::<StandardPolicy, Backend>(256, 16);
                    assert!(!p.is_null());
                    p.write_bytes(0xA5, 256);
                    thread_free::<StandardPolicy, Backend>(p);
                }
                decay_step();

                let before = decay_step_generation();
                store_purge_cadence(Duration::from_millis(5));
                init_decay_engine();
                request_decay_step();
                assert!(wait_for_decay_step(before, Duration::from_secs(5)));

                store_purge_cadence(Duration::ZERO);
                init_decay_engine();
                assert!(wait_for_decay_shutdown(Duration::from_secs(5)));
            })
            .is_ok();
            // SAFETY: terminate child directly after fork.
            unsafe { _exit(i32::from(!ok)) };
        }

        let mut status = 0_i32;
        // SAFETY: `pid > 0` is a valid direct child process.
        let waited = unsafe { waitpid(pid, &raw mut status, 0) };
        assert_eq!(waited, pid, "waitpid failed");
        // POSIX WIFEXITED(status): (status & 0x7f) == 0, exit code = (status >> 8) & 0xff.
        assert_eq!(status & 0x7f, 0, "child terminated by signal: {status:#x}");
        assert_eq!(
            (status >> 8) & 0xff,
            0,
            "child exited non-zero: {status:#x}"
        );
    }

    stop.store(true, Ordering::Relaxed);
    for w in workers {
        w.join().expect("worker panicked");
    }

    store_purge_cadence(Duration::ZERO);
    init_decay_engine();
    assert!(wait_for_decay_shutdown(Duration::from_secs(5)));
    decay_step();
}
