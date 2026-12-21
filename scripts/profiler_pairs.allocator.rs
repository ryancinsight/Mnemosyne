//! Exercise the actual facade with its allocation and free dispatch guards.
use mnemosyne::Mnemosyne;
use mnemosyne_core::SampleInterval;
use mnemosyne_prof as prof;
use std::alloc::{GlobalAlloc, Layout};
use std::hint::black_box;
use std::time::Instant;

#[inline(never)]
fn pairs(n: usize) {
    let layout = Layout::new::<[u64; 8]>();
    for _ in 0..n {
        // SAFETY: the fixed layout is nonempty and valid.
        let ptr = black_box(unsafe { Mnemosyne.alloc(layout) });
        assert!(!ptr.is_null());
        // SAFETY: return this live block exactly once with its original layout.
        unsafe { Mnemosyne.dealloc(ptr, layout) };
    }
}

fn measure(name: &str) {
    const N: usize = 2_000_000;
    pairs(N / 10);
    let start = Instant::now();
    pairs(N);
    let elapsed = start.elapsed().as_nanos();
    println!("{name} {elapsed} {N}");
}

fn main() {
    measure("allocator_disabled");
    prof::enable_profiling(SampleInterval::new(1 << 48));
    measure("allocator_budget");
    prof::reset_profiler_for_testing();
}
