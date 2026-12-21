//! Allocation and deallocation entry points the allocator crates call on
//! every allocation and free, with their `#[inline(never)]` cold paths.

use core::sync::atomic::Ordering;

use crate::control::{
    ALLOC_HOOK, FREE_HOOK, FREE_HOOK_BIT, FREE_WORK_STATE, Generation, LEAK_DETECTOR_ACTIVE,
    PROFILING_ACTIVE, PROFILING_OR_HOOKS_ACTIVE,
};
use crate::sampler;
use crate::tls::{HookGuard, should_skip_alloc_fast_path};
use mnemosyne_core::{FreedExtent, RequestedBytes};

/// Entry point invoked on every successful memory allocation.
///
/// Calls any registered custom user hook and registers a sample if the
/// Poisson heap sampler is active.
#[inline(always)]
pub fn on_alloc(ptr: *mut u8, requested: RequestedBytes) {
    if !PROFILING_OR_HOOKS_ACTIVE.load(Ordering::Relaxed) {
        return;
    }

    let hook_ptr = ALLOC_HOOK.load(Ordering::Relaxed);
    let leak_inactive = !LEAK_DETECTOR_ACTIVE.load(Ordering::Relaxed);
    let size = requested.get();
    if should_skip_alloc_fast_path(size, hook_ptr.is_null(), leak_inactive) {
        return;
    }

    on_alloc_cold(ptr, size);
}

#[inline(never)]
fn on_alloc_cold(ptr: *mut u8, size: usize) {
    if ptr.is_null() {
        return;
    }
    let Some(generation) = Generation::current() else {
        return;
    };

    let hook_ptr = ALLOC_HOOK.load(Ordering::Relaxed);
    let active = PROFILING_ACTIVE.load(Ordering::Relaxed);
    let leak_active = LEAK_DETECTOR_ACTIVE.load(Ordering::Relaxed);
    if hook_ptr.is_null() && !active && !leak_active {
        return;
    }

    let Some(guard) = HookGuard::enter(false) else {
        return;
    };

    if !hook_ptr.is_null() {
        // SAFETY: `hook_ptr` is non-null (just checked) and was published by
        // `register_alloc_hook` via `cast::hook_slot_pointer` from a real
        // `unsafe extern "C" fn(*mut c_void, usize)` under `Release`/`Acquire`
        // ordering, so transmuting it back to that exact signature reconstructs
        // a valid function pointer.
        let hook: unsafe extern "C" fn(*mut core::ffi::c_void, usize) =
            unsafe { core::mem::transmute(hook_ptr) };
        // SAFETY: `ptr`/`size` are the just-completed allocation's address and
        // size; the registered hook upholds its own `extern "C"` contract.
        guard.user_callback(|| unsafe { hook(ptr.cast::<core::ffi::c_void>(), size) });
    }

    if active || leak_active {
        sampler::sample_alloc_inner(generation, ptr, size, leak_active);
    }
}

/// Returns whether deallocating `ptr_addr` must invoke [`on_free`].
///
/// Unlike [`is_active`](crate::is_active), this stays `true` while sampled
/// allocations remain resident even after profiling or leak detection has been
/// disabled, so frees drain stale samples instead of leaking them into a later
/// [`dump_leaks`](crate::dump_leaks).
#[inline(always)]
pub fn has_free_work(ptr_addr: usize) -> bool {
    let state = FREE_WORK_STATE.0.load(Ordering::Relaxed);
    if state == 0 {
        return false;
    }
    (state & FREE_HOOK_BIT) != 0 || sampler::has_active_sample_for(ptr_addr)
}

/// Entry point invoked on every successful memory deallocation.
///
/// Calls any registered custom user hook and removes the sampled allocation
/// if one is resident. Sample removal runs whenever resident samples exist —
/// even after profiling/leak detection has been disabled — so stale samples
/// drain on free instead of being reported as leaks by a later
/// [`dump_leaks`](crate::dump_leaks).
#[inline(always)]
pub fn on_free(ptr: *mut u8, freed: FreedExtent) {
    // The cold path has work exactly when a free hook is registered or a
    // resident sample may need eviction; the profiling/leak flags are
    // irrelevant to frees (see `on_free_cold`).
    if !has_free_work(ptr.addr()) {
        return;
    }

    on_free_cold(ptr, freed.as_usize());
}

#[inline(never)]
fn on_free_cold(ptr: *mut u8, size: usize) {
    if ptr.is_null() {
        return;
    }
    let Some(generation) = Generation::current() else {
        return;
    };

    // Pairs with `FREE_WORK_STATE.0.fetch_or(FREE_HOOK_BIT, Release)` in
    // `register_free_hook` so observing `FREE_HOOK_BIT` implies observing the
    // `FREE_HOOK` store that preceded it.
    core::sync::atomic::fence(Ordering::Acquire);
    let hook_ptr = FREE_HOOK.load(Ordering::Relaxed);
    // Sample removal is state hygiene, not sampling: a block recorded while
    // the sampler or leak detector was active must still be evicted when it
    // is freed after those modes were disabled. Gating removal on the active
    // flags would (a) make a later `dump_leaks` falsely report the freed
    // block and (b) leave the pointer's occupancy flag set forever, taxing
    // every subsequent free in that shard with this cold call. Gate on
    // resident samples instead.
    let samples_resident = sampler::has_active_sample_for(ptr.addr());
    if hook_ptr.is_null() && !samples_resident {
        return;
    }

    // A user callback runs without profiler locks. Nested frees can evict
    // existing samples there, while internal allocator reentry stays blocked.
    let Some(guard) = HookGuard::enter(true) else {
        return;
    };

    if !guard.is_nested() && !hook_ptr.is_null() {
        // SAFETY: `hook_ptr` is non-null and was published by
        // `register_free_hook` via `cast::hook_slot_pointer` from a real
        // `unsafe extern "C" fn(*mut c_void, usize)`, so transmuting it back to
        // that exact signature reconstructs a valid function pointer.
        let hook: unsafe extern "C" fn(*mut core::ffi::c_void, usize) =
            unsafe { core::mem::transmute(hook_ptr) };
        // SAFETY: `ptr`/`size` describe the allocation being freed; the
        // registered hook upholds its own `extern "C"` contract.
        guard.user_callback(|| unsafe { hook(ptr.cast::<core::ffi::c_void>(), size) });
    }

    if samples_resident {
        sampler::sample_free_inner(generation, ptr);
    }
}
