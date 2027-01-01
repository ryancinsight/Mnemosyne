use super::state::NUM_CPU_SLOTS;
use super::types::PerCpuCacheHandle;
use core::sync::atomic::Ordering;
use std::sync::{Arc, Barrier};
use std::vec::Vec;

#[test]
fn cache_handle_allocates_storage_on_first_access() {
    let handle = PerCpuCacheHandle::new();
    assert_eq!(handle.try_get().map(|cache| cache.slots.len()), None);

    let cache = handle.get();
    assert_eq!(cache.slots.len(), NUM_CPU_SLOTS);
    assert!(
        cache.slots[0].blocks[0][0]
            .load(Ordering::Relaxed)
            .is_null()
    );

    assert_eq!(
        handle.try_get().map(|cache| cache.slots.len()),
        Some(NUM_CPU_SLOTS)
    );
}

#[cfg(not(miri))]
#[test]
fn cache_handle_initializes_off_stack_on_small_thread_stack() {
    // `PerCpuCache` is ~720 KiB; constructing it on the stack overflows a 512 KiB
    // thread stack. Mapping it directly through the backend keeps stack usage O(1).
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let handle = PerCpuCacheHandle::new();
            let cache = handle.try_get_or_init().expect("per-CPU cache allocation");
            assert_eq!(cache.slots.len(), NUM_CPU_SLOTS);
            assert!(
                cache.slots[NUM_CPU_SLOTS - 1].blocks[0][0]
                    .load(Ordering::Relaxed)
                    .is_null()
            );
        })
        .expect("spawn small-stack thread")
        .join()
        .expect("small-stack thread must not overflow");
}

#[test]
fn cache_handle_concurrent_init_publishes_one_instance() {
    let handle = Arc::new(PerCpuCacheHandle::new());
    let threads = if cfg!(miri) { 2 } else { 4 };
    let barrier = Arc::new(Barrier::new(threads));

    let addrs: Vec<usize> = (0..threads)
        .map(|_| {
            let handle = Arc::clone(&handle);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                let cache = handle.try_get_or_init().expect("per-CPU cache allocation");
                core::ptr::from_ref(cache).addr()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|join| join.join().expect("worker must succeed"))
        .collect();

    assert!(addrs.iter().all(|&addr| addr == addrs[0] && addr != 0));
}
