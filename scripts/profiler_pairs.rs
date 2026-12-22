//! Time only public profiler events on opaque addresses, excluding allocator noise.
use mnemosyne_core::{BlockBytes, FreedExtent, RequestedBytes, SampleInterval};
use mnemosyne_prof as prof;
use std::hint::black_box;
use std::time::Instant;

unsafe extern "C" fn hook(ptr: *mut core::ffi::c_void, size: usize) {
    black_box((ptr, size));
}

#[inline(never)]
fn pairs(n: usize) {
    for i in 0..n {
        let ptr = core::ptr::without_provenance_mut(black_box(0x1000 + (i & 63) * 64));
        prof::on_alloc(ptr, RequestedBytes::new(64));
        prof::on_free(ptr, FreedExtent::Block(BlockBytes::new(64)));
    }
}

#[expect(
    clippy::allow_attributes,
    reason = "`expect(deprecated)` would fail on the PR base, where nothing here is deprecated"
)]
#[allow(
    deprecated,
    reason = "the profiler workflow builds this file against the PR base too, which has no `test_hooks`; `allow` holds on both"
)]
fn measure(name: &str, n: usize) {
    pairs(n / 10);
    let start = Instant::now();
    pairs(n);
    let elapsed = start.elapsed().as_nanos();
    for i in 0..64 {
        assert!(!prof::has_free_work(0x1000 + 64 * i));
    }
    println!("{name} {elapsed} {n}");
    prof::reset_profiler_for_testing();
}

fn main() {
    measure("disabled", 40_000_000);
    prof::enable_profiling(SampleInterval::new(1 << 48));
    measure("budget", 20_000_000);
    prof::register_alloc_hook(Some(hook));
    measure("callback", 5_000_000);
    prof::enable_leak_detector();
    let probe = core::ptr::without_provenance_mut(0x1000);
    prof::on_alloc(probe, RequestedBytes::new(64));
    assert!(prof::has_free_work(probe.addr()));
    prof::on_free(probe, FreedExtent::Block(BlockBytes::new(64)));
    measure("capture", 20_000);
}
