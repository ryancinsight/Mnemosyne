//! Dedicated process so no other test can pre-initialize the static cache.
#![cfg(not(miri))] // Native stack limit and real global allocator.

use mnemosyne::counting::{AllocationDelta, CountingAllocator, measure};
use mnemosyne_core::StandardPolicy;
use mnemosyne_local::per_cpu::{self, PerCpuCacheHandle};
use std::hint::black_box;

#[global_allocator]
static ALLOCATOR: CountingAllocator<mnemosyne::Mnemosyne> =
    CountingAllocator::new(mnemosyne::Mnemosyne);

#[test]
fn small_stack_first_free_and_deref_bypass_global_allocator() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let mut byte = 0_u8;
            let ptr = &raw mut byte;
            let ((), delta) = measure(|| {
                assert!(per_cpu::try_alloc_cpu::<StandardPolicy>(0).is_null());
                assert!(!per_cpu::try_free_cpu(ptr, 0, true));
                assert!(per_cpu::try_free_cpu(ptr, 0, false));
                assert_eq!(per_cpu::try_alloc_cpu::<StandardPolicy>(0), ptr);
                let local = PerCpuCacheHandle::new();
                black_box(&*local);
                drop(local);
            });
            assert_eq!(delta, AllocationDelta::default());
        })
        .expect("spawn small-stack thread")
        .join()
        .expect("first use must fit on the small stack");
}
