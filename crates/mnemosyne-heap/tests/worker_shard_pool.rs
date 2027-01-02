//! Integration tests for M:N `WorkerShardPool`.

use core::alloc::Layout;
use mnemosyne_backend::MemoryBackendWrapper as Backend;
use mnemosyne_core::{StandardPolicy, WakeEvent};
use mnemosyne_heap::WorkerShardPool;
use std::sync::Arc;
use std::thread;

#[test]
fn try_acquire_and_acquire_preferred_semantics() {
    let pool: WorkerShardPool<StandardPolicy, Backend, 4> = WorkerShardPool::new();
    assert_eq!(pool.shard_count(), 4);

    let preferred = pool.acquire_preferred(6);
    assert_eq!(preferred.shard_index(), 2);
    drop(preferred);

    let l0 = pool.try_acquire().expect("shard 0");
    let l1 = pool.try_acquire().expect("shard 1");
    let l2 = pool.try_acquire().expect("shard 2");
    let l3 = pool.try_acquire().expect("shard 3");
    assert_eq!(pool.stats().busy_shards, 4);
    assert!(pool.try_acquire().is_none());

    let freed_idx = l2.shard_index();
    drop(l2);
    let reused = pool.try_acquire().expect("one shard free");
    assert_eq!(reused.shard_index(), freed_idx);

    drop((l0, l1, l3, reused));
    let stats = pool.stats();
    assert_eq!(stats.busy_shards, 0);
    assert_eq!(stats.total_acquires, 6);
    assert_eq!(stats.total_releases, 6);
}

#[test]
fn thirty_two_workers_multiplex_over_four_shards() {
    let pool: Arc<WorkerShardPool<StandardPolicy, Backend, 4>> = Arc::new(WorkerShardPool::new());
    let workers = if cfg!(miri) { 8 } else { 32 };
    let iters = if cfg!(miri) { 4 } else { 16 };
    let layout = Layout::from_size_align(64, 16).expect("valid layout");

    let mut handles = Vec::with_capacity(workers);
    for worker_id in 0..workers {
        let pool = Arc::clone(&pool);
        handles.push(thread::spawn(move || {
            for iter in 0..iters {
                let lease = if iter % 2 == 0 {
                    pool.acquire()
                } else {
                    pool.acquire_preferred(worker_id)
                };
                let ptr = lease.alloc(layout);
                assert!(!ptr.is_null());
                let pattern = ((worker_id ^ iter) & 0xFF) as u8;
                // SAFETY: `ptr` owns `layout.size()` bytes allocated by `lease`.
                unsafe {
                    ptr.write_bytes(pattern, layout.size());
                    assert!(
                        core::slice::from_raw_parts(ptr, layout.size())
                            .iter()
                            .all(|&b| b == pattern)
                    );
                    lease.free(ptr);
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("worker panicked");
    }

    let stats = pool.stats();
    assert_eq!(stats.shard_count, 4);
    assert_eq!(stats.busy_shards, 0);
    assert_eq!(stats.total_acquires, stats.total_releases);
    assert_eq!(stats.total_acquires, (workers * iters) as u64);
}

#[test]
fn maintenance_wake_bits_and_signal_all() {
    let pool: WorkerShardPool<StandardPolicy, Backend, 4> = WorkerShardPool::new();

    {
        let lease = pool.acquire_preferred(1);
        assert!(!lease.sweep_if_signaled());
    }

    // Unrelated events must not trigger a maintenance sweep.
    let _ = pool.signal_maintenance(1, WakeEvent::DeviceFenceReady);
    {
        let lease = pool.acquire_preferred(1);
        assert!(!lease.sweep_if_signaled());
    }
    assert_eq!(pool.stats().sweep_count, 0);

    for (idx, event) in [
        (0, WakeEvent::DecayDue),
        (1, WakeEvent::DomainPressureHigh),
        (2, WakeEvent::ExternalFlushRequested),
    ] {
        let _ = pool.signal_maintenance(idx, event);
        let lease = pool.acquire_preferred(idx);
        assert!(lease.sweep_if_signaled());
        assert!(!lease.sweep_if_signaled());
    }
    assert_eq!(pool.stats().sweep_count, 3);

    pool.signal_all(WakeEvent::DecayDue);
    for idx in 0..4 {
        let lease = pool.acquire_preferred(idx);
        assert_eq!(lease.shard_index(), idx);
        assert!(lease.sweep_if_signaled());
    }
    assert_eq!(pool.stats().sweep_count, 7);
}

#[test]
fn shard_lease_realloc_preserves_payload_across_grow_and_shrink() {
    let pool: WorkerShardPool<StandardPolicy, Backend, 2> = WorkerShardPool::new();
    let small = Layout::from_size_align(48, 16).expect("small layout");
    let grown = Layout::from_size_align(512, 16).expect("grown layout");
    let shrunk = Layout::from_size_align(64, 16).expect("shrunk layout");

    let lease = pool.acquire_preferred(0);
    let p = lease.alloc(small);
    assert!(!p.is_null());
    // SAFETY: `p` is live and holds at least `small.size()` bytes on this shard.
    unsafe {
        for i in 0..small.size() {
            p.add(i).write((i as u8).wrapping_mul(3).wrapping_add(7));
        }
        let usable = mnemosyne_local::usable_size(p);
        let p = lease.realloc(p, small, grown, usable);
        assert!(!p.is_null());
        for i in 0..small.size() {
            assert_eq!(p.add(i).read(), (i as u8).wrapping_mul(3).wrapping_add(7));
        }
        let usable = mnemosyne_local::usable_size(p);
        let p = lease.realloc(p, grown, shrunk, usable);
        assert!(!p.is_null());
        for i in 0..small.size() {
            assert_eq!(p.add(i).read(), (i as u8).wrapping_mul(3).wrapping_add(7));
        }
        lease.free(p);
    }
}
