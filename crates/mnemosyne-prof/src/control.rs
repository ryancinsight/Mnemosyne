//! Profiler control plane: mode flags, trace-hook slots, and the public
//! enable/disable/register entry points that keep the aggregate fast-path
//! flag coherent.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU64, AtomicUsize, Ordering};

use mnemosyne_core::SampleInterval;

use crate::{cast, sampler};

pub(crate) static ALLOC_HOOK: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(crate) static FREE_HOOK: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());

pub(crate) static PROFILING_ACTIVE: AtomicBool = AtomicBool::new(false);
pub(crate) static LEAK_DETECTOR_ACTIVE: AtomicBool = AtomicBool::new(false);
// Publish one dispatch decision under UPDATE_LOCK. A free hook by itself
// counts for is_active(), but need not touch TLS on any allocation.
const INACTIVE: u8 = 0;
const FREE_ONLY: u8 = 1;
pub(crate) const BUDGETED: u8 = 2;
const EVERY_ALLOC: u8 = 3;
pub(crate) static ALLOC_MODE: AtomicU8 = AtomicU8::new(INACTIVE);

/// Cache-line-isolated atomic word so shard 0↔1 transitions and hook updates
/// never invalidate the read-mostly control-plane flags (`ALLOC_MODE`,
/// `SAMPLING_EPOCH`, `FREE_HOOK`, `ALLOC_HOOK`).
#[cfg_attr(any(target_arch = "aarch64", target_arch = "x86_64"), repr(align(128)))]
#[cfg_attr(
    not(any(target_arch = "aarch64", target_arch = "x86_64")),
    repr(align(64))
)]
pub(crate) struct CacheAlignedUsize(pub(crate) AtomicUsize);

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
const _: () = assert!(core::mem::align_of::<CacheAlignedUsize>() == 128);
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const _: () = assert!(core::mem::align_of::<CacheAlignedUsize>() == 64);

/// High bit records whether `FREE_HOOK` is non-null; lower bits hold the
/// exact count of non-empty shards (`0..=64`) in `sampler::store::ACTIVE_SAMPLES`.
/// Packing both into one word lets idle frees pay a single relaxed load while
/// avoiding per-sample global RMW contention in leak-detector mode.
pub(crate) const FREE_HOOK_BIT: usize = 1usize << (usize::BITS - 1);
pub(crate) static FREE_WORK_STATE: CacheAlignedUsize = CacheAlignedUsize(AtomicUsize::new(0));
pub(crate) static SAMPLE_INTERVAL: AtomicUsize = AtomicUsize::new(512 * 1024); // Default 512 KB
pub(crate) static SAMPLING_EPOCH: AtomicUsize = AtomicUsize::new(0);

// Unlike SAMPLING_EPOCH, this only changes when stack identities are invalidated.
// Serialize complete resets without nesting UPDATE_LOCK and allocator shard locks.
static RESET_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static RESET_GENERATION: AtomicU64 = AtomicU64::new(0);

/// A cold operation's authority to mutate the sample and interner shards.
/// Odd values close admission until all old IDs have been retired.
#[derive(Clone, Copy)]
pub(crate) struct Generation(u64);

impl Generation {
    #[inline]
    pub(crate) fn current() -> Option<Self> {
        let value = RESET_GENERATION.load(Ordering::Acquire);
        (value & 1 == 0).then_some(Self(value))
    }

    /// Check under each mutating shard lock. Either reset still has to clear
    /// this shard, or its unlock synchronizes the invalidation with this read.
    #[inline]
    pub(crate) fn is_current(self) -> bool {
        RESET_GENERATION.load(Ordering::Relaxed) == self.0
    }
}

/// Serializes control-plane updates (hook registration, sampler and
/// leak-detector enable/disable) with the recompute of
/// `ALLOC_MODE`.
///
/// Without it the recompute has a lost-update race: registrar A stores its
/// flag and computes the aggregate; registrar B stores its flag, computes,
/// and stores its aggregate; then A stores an aggregate that was computed
/// *before* B's flag store — stranding `ALLOC_MODE` stale
/// (hooks that silently never fire, or a permanent fast-path tax). Holding
/// the lock across (flag store + recompute + aggregate store) orders the
/// critical sections, so whichever registrar recomputes last observes every
/// earlier flag store. Control-plane only — never taken on alloc/free paths
/// — so a mutex is appropriate.
static UPDATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs `store` (the registrar's own flag store) and the aggregate recompute
/// as one critical section under [`UPDATE_LOCK`].
fn store_flags_then_update_active(store: impl FnOnce()) {
    let _guard = UPDATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    store();
    let mode = if LEAK_DETECTOR_ACTIVE.load(Ordering::Acquire)
        || !ALLOC_HOOK.load(Ordering::Acquire).is_null()
    {
        EVERY_ALLOC
    } else if PROFILING_ACTIVE.load(Ordering::Acquire) {
        BUDGETED
    } else if FREE_HOOK.load(Ordering::Acquire).is_null() {
        INACTIVE
    } else {
        FREE_ONLY
    };
    ALLOC_MODE.store(mode, Ordering::Release);
}

/// Registers a custom user allocation tracing hook.
pub fn register_alloc_hook(hook: Option<unsafe extern "C" fn(*mut core::ffi::c_void, usize)>) {
    let ptr = match hook {
        Some(f) => cast::hook_slot_pointer(f),
        None => core::ptr::null_mut(),
    };
    store_flags_then_update_active(|| ALLOC_HOOK.store(ptr, Ordering::Release));
}

/// Registers a custom user deallocation tracing hook.
pub fn register_free_hook(hook: Option<unsafe extern "C" fn(*mut core::ffi::c_void, usize)>) {
    let ptr = match hook {
        Some(f) => cast::hook_slot_pointer(f),
        None => core::ptr::null_mut(),
    };
    store_flags_then_update_active(|| {
        FREE_HOOK.store(ptr, Ordering::Release);
        if ptr.is_null() {
            FREE_WORK_STATE
                .0
                .fetch_and(!FREE_HOOK_BIT, Ordering::Release);
        } else {
            FREE_WORK_STATE.0.fetch_or(FREE_HOOK_BIT, Ordering::Release);
        }
    });
}

/// Enables the built-in Poisson heap sampler.
pub fn enable_profiling(sample_interval: SampleInterval) {
    store_flags_then_update_active(|| {
        SAMPLE_INTERVAL.store(sample_interval.get(), Ordering::Relaxed);
        SAMPLING_EPOCH.fetch_add(1, Ordering::Release);
        PROFILING_ACTIVE.store(true, Ordering::Release);
    });
}

/// Disables the built-in Poisson heap sampler.
pub fn disable_profiling() {
    store_flags_then_update_active(|| PROFILING_ACTIVE.store(false, Ordering::Release));
}

/// Returns whether the built-in heap sampler is currently active.
pub fn is_profiling_enabled() -> bool {
    PROFILING_ACTIVE.load(Ordering::Acquire)
}

/// Resets the profiler state, trace hooks, and sampled data.
///
/// The one body behind the test hook ([`crate::test_hooks`] with the
/// `test-hooks` feature, and the deprecated root path until 0.16.0).
///
/// In-flight sample operations cannot publish or retire IDs across reset.
/// Callbacks already running are not joined. A concurrent enable after the
/// flags are cleared takes effect for sampling once both tables are reset.
pub(crate) fn reset_profiler_state() {
    let _guard = crate::tls::HookGuard::internal();
    let _reset = RESET_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    store_flags_then_update_active(|| {
        RESET_GENERATION.fetch_add(1, Ordering::Release);
        PROFILING_ACTIVE.store(false, Ordering::Release);
        LEAK_DETECTOR_ACTIVE.store(false, Ordering::Release);
        ALLOC_HOOK.store(core::ptr::null_mut(), Ordering::Release);
        FREE_HOOK.store(core::ptr::null_mut(), Ordering::Release);
        FREE_WORK_STATE
            .0
            .fetch_and(!FREE_HOOK_BIT, Ordering::Release);
        SAMPLE_INTERVAL.store(SampleInterval::DEFAULT.get(), Ordering::Relaxed);
        SAMPLING_EPOCH.fetch_add(1, Ordering::Release);
    });
    sampler::reset_sampler_state();
    RESET_GENERATION.fetch_add(1, Ordering::Release);
}

/// Enables the built-in memory leak detector, tracking every allocation with its backtrace.
pub fn enable_leak_detector() {
    store_flags_then_update_active(|| LEAK_DETECTOR_ACTIVE.store(true, Ordering::Release));
}

/// Disables the built-in memory leak detector.
pub fn disable_leak_detector() {
    store_flags_then_update_active(|| LEAK_DETECTOR_ACTIVE.store(false, Ordering::Release));
}

/// Returns whether the memory leak detector is currently active.
pub fn is_leak_detector_enabled() -> bool {
    LEAK_DETECTOR_ACTIVE.load(Ordering::Acquire)
}

/// Returns whether any tracing hook, the heap sampler, or the leak detector
/// is currently active (the aggregate flag the allocator fast path checks).
#[inline(always)]
pub fn is_active() -> bool {
    ALLOC_MODE.load(Ordering::Relaxed) != INACTIVE
}
