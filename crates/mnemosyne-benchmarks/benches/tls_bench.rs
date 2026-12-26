#![cfg_attr(nightly_tls_active, feature(thread_local))]

use criterion::{Criterion, criterion_group, criterion_main};
use mnemosyne_backend::MemoryBackendWrapper;
use mnemosyne_core::os_tls::{AtomicOsTlsKey, NO_KEY};
use mnemosyne_local::LocalAllocatorSlot;
use mnemosyne_local::tls::{
    AsmTls, CachedCellTls, NativeOsTls, StandardTls, TlsProvider, TlsSlotAccess,
};
use std::hint::black_box;

std::thread_local! {
    static DUMMY_SLOT: LocalAllocatorSlot<MemoryBackendWrapper> = const { LocalAllocatorSlot::new() };
}
std::thread_local! {
    static DUMMY_CACHE_CELL: core::cell::Cell<*mut core::ffi::c_void> = const { core::cell::Cell::new(core::ptr::null_mut()) };
}

static DUMMY_OS_TLS_KEY: AtomicOsTlsKey = AtomicOsTlsKey::new(NO_KEY);

#[cfg(nightly_tls_active)]
#[thread_local]
static mut BENCH_QUICK_PTR: *mut core::ffi::c_void = core::ptr::null_mut();

struct BenchSlotAccess;

impl TlsSlotAccess<MemoryBackendWrapper> for BenchSlotAccess {
    #[inline(always)]
    fn get_slot_standard<R>(f: impl FnOnce(&LocalAllocatorSlot<MemoryBackendWrapper>) -> R) -> R {
        DUMMY_SLOT.with(f)
    }

    #[inline(always)]
    fn get_cached_cell<R>(f: impl FnOnce(&core::cell::Cell<*mut core::ffi::c_void>) -> R) -> R {
        DUMMY_CACHE_CELL.with(f)
    }

    #[inline(always)]
    fn arm_thread_exit(_slot: &LocalAllocatorSlot<MemoryBackendWrapper>) {
        // No-op for benchmarking standard path
    }

    #[inline(always)]
    fn get_os_tls_key() -> &'static AtomicOsTlsKey {
        &DUMMY_OS_TLS_KEY
    }

    #[cfg(nightly_tls_active)]
    #[inline(always)]
    fn get_slot_nightly<R>(f: impl FnOnce(&LocalAllocatorSlot<MemoryBackendWrapper>) -> R) -> R {
        DUMMY_SLOT.with(f)
    }

    #[cfg(nightly_tls_active)]
    #[inline(always)]
    fn get_quick_allocator_ptr() -> *mut core::ffi::c_void {
        unsafe { BENCH_QUICK_PTR }
    }

    #[cfg(nightly_tls_active)]
    #[inline(always)]
    fn set_quick_allocator_ptr(ptr: *mut core::ffi::c_void) {
        unsafe {
            BENCH_QUICK_PTR = ptr;
        }
    }
}

type BenchStandard = StandardTls<MemoryBackendWrapper, BenchSlotAccess>;
type BenchCachedCell = CachedCellTls<MemoryBackendWrapper, BenchSlotAccess>;
type BenchNativeOs = NativeOsTls<MemoryBackendWrapper, BenchSlotAccess>;
type BenchAsm = AsmTls<MemoryBackendWrapper, BenchSlotAccess>;

fn bench_tls_lookup(c: &mut Criterion) {
    let mut group = c.benchmark_group("TLS Lookup Overhead");

    group.bench_function("StandardTls (std::thread_local!)", |b| {
        b.iter(|| {
            let ptr = <BenchStandard as TlsProvider<MemoryBackendWrapper>>::get_allocator_ptr();
            black_box(ptr);
        })
    });

    group.bench_function("CachedCellTls (thread_local! Cell)", |b| {
        // Warm up and cache the pointer
        let _ = <BenchCachedCell as TlsProvider<MemoryBackendWrapper>>::get_allocator_ptr();
        b.iter(|| {
            let ptr = <BenchCachedCell as TlsProvider<MemoryBackendWrapper>>::get_allocator_ptr();
            black_box(ptr);
        })
    });

    group.bench_function("NativeOsTls (TlsGetValue)", |b| {
        // Warm up and cache the pointer
        let _ = <BenchNativeOs as TlsProvider<MemoryBackendWrapper>>::get_allocator_ptr();
        b.iter(|| {
            let ptr = <BenchNativeOs as TlsProvider<MemoryBackendWrapper>>::get_allocator_ptr();
            black_box(ptr);
        })
    });

    group.bench_function("AsmTls (Direct TEB gs:[0x30] access)", |b| {
        // Warm up and cache the pointer
        let _ = <BenchAsm as TlsProvider<MemoryBackendWrapper>>::get_allocator_ptr();
        b.iter(|| {
            let ptr = <BenchAsm as TlsProvider<MemoryBackendWrapper>>::get_allocator_ptr();
            black_box(ptr);
        })
    });

    group.finish();
}

criterion_group! {
    name = benches;
    // Flat 10-sample budget matching branded_access: each row runs 0.1 s of warm-up and
    // 0.5 s of measurement, keeping the binary inside its share of the suite wall bound.
    config = Criterion::default()
        .sample_size(10)
        .warm_up_time(core::time::Duration::from_millis(100))
        .measurement_time(core::time::Duration::from_millis(500));
    targets = bench_tls_lookup
}
criterion_main!(benches);
