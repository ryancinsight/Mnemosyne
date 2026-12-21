use core::cell::Cell;
use core::sync::atomic::Ordering;

use crate::control::SAMPLING_EPOCH;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HookPhase {
    Idle,
    Internal,
    UserCallback,
}

struct ThreadState {
    bytes_until_sample: Cell<usize>,
    sampling_epoch: Cell<usize>,
    phase: Cell<HookPhase>,
}

impl ThreadState {
    const fn new() -> Self {
        Self {
            bytes_until_sample: Cell::new(0),
            sampling_epoch: Cell::new(0),
            phase: Cell::new(HookPhase::Idle),
        }
    }

    #[inline(always)]
    fn debit(&self, size: usize) -> bool {
        if self.sampling_epoch.get() != SAMPLING_EPOCH.load(Ordering::Relaxed) {
            self.refresh_epoch();
            return false;
        }
        let remaining = self.bytes_until_sample.get();
        if remaining <= size {
            return false;
        }
        self.bytes_until_sample.set(remaining - size);
        true
    }

    // Only the first debit after an interval change needs to acquire it.
    #[cold]
    #[inline(never)]
    fn refresh_epoch(&self) {
        self.sampling_epoch
            .set(SAMPLING_EPOCH.load(Ordering::Acquire));
        self.bytes_until_sample.set(0);
    }
}

// Keep the const, non-Drop state inside its owning TLS access. A second
// destructor-less OS slot cannot track the lifetime of boxed pthread TLS.
#[cfg(nightly_tls_active)]
#[thread_local]
static THREAD_STATE: ThreadState = ThreadState::new();

#[cfg(not(nightly_tls_active))]
std::thread_local! {
    static THREAD_STATE: ThreadState = const { ThreadState::new() };
}

/// As in mnemosyne-local's bootstrap guard, fail closed during teardown.
/// The short field edits never allocate, invoke user code or reenter TLS.
#[inline(always)]
fn with_state<R>(unavailable: R, f: impl FnOnce(&ThreadState) -> R) -> R {
    #[cfg(test)]
    if tests::UNAVAILABLE.try_with(Cell::get).unwrap_or(true) {
        return unavailable;
    }
    #[cfg(nightly_tls_active)]
    {
        let _ = unavailable;
        f(&THREAD_STATE)
    }
    #[cfg(not(nightly_tls_active))]
    {
        THREAD_STATE.try_with(f).unwrap_or(unavailable)
    }
}

#[inline(always)]
pub(crate) fn should_skip_alloc_fast_path(
    size: usize,
    hook_absent: bool,
    leak_inactive: bool,
) -> bool {
    with_state(true, |state| {
        state.phase.get() != HookPhase::Idle || (hook_absent && leak_inactive && state.debit(size))
    })
}

#[inline]
pub(crate) fn debit_sampling_budget(size: usize) -> bool {
    with_state(true, |state| state.debit(size))
}

#[inline]
pub(crate) fn set_sampling_budget(bytes: usize) {
    with_state((), |state| state.bytes_until_sample.set(bytes));
}

pub(crate) struct HookGuard(HookPhase);

impl HookGuard {
    pub(crate) fn enter(allow_nested_free: bool) -> Option<Self> {
        with_state(None, |state| {
            let phase = state.phase.get();
            if phase == HookPhase::Idle || (allow_nested_free && phase == HookPhase::UserCallback) {
                state.phase.set(HookPhase::Internal);
                Some(Self(phase))
            } else {
                None
            }
        })
    }

    pub(crate) fn internal() -> Option<Self> {
        Self::replace(HookPhase::Internal)
    }

    pub(crate) fn user_callback(&self, f: impl FnOnce()) {
        if let Some(_guard) = Self::replace(HookPhase::UserCallback) {
            f();
        }
    }

    pub(crate) fn is_nested(&self) -> bool {
        self.0 == HookPhase::UserCallback
    }

    fn replace(phase: HookPhase) -> Option<Self> {
        with_state(None, |state| Some(Self(state.phase.replace(phase))))
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        with_state((), |state| state.phase.set(self.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicBool;
    use mnemosyne_core::{BlockBytes, FreedExtent, RequestedBytes};

    std::thread_local! {
        // Native const TLS normally outlives all destructors. Force the other
        // allowed outcome (unavailable boxed TLS) on just this thread.
        pub(super) static UNAVAILABLE: Cell<bool> = const { Cell::new(false) };
    }

    #[test]
    fn unavailable_state_suppresses_callbacks_and_sampling() {
        let _lock = crate::tests::lock_profiler_state();
        crate::reset_profiler_for_testing();
        crate::enable_leak_detector();
        std::thread::spawn(|| {
            let live = core::ptr::without_provenance_mut(0x4080);
            crate::on_alloc(live, RequestedBytes::new(64));
            let guard = HookGuard::enter(false).expect("idle worker");
            UNAVAILABLE.set(true);
            guard.user_callback(|| panic!("unguarded callback"));
            drop(guard);
            assert!(HookGuard::enter(true).is_none());
            assert!(debit_sampling_budget(1));
            let ptr = core::ptr::without_provenance_mut(0x4000);
            crate::on_alloc(ptr, RequestedBytes::new(64));
            assert!(!crate::has_free_work(ptr.addr()));
            crate::on_free(live, FreedExtent::Block(BlockBytes::new(64)));
            assert!(crate::has_free_work(live.addr()));
        })
        .join()
        .expect("worker must terminate normally");
        crate::reset_profiler_for_testing();
    }

    #[test]
    fn late_destructor_can_drain_a_sample() {
        static AVAILABLE: AtomicBool = AtomicBool::new(false);
        static RAN: AtomicBool = AtomicBool::new(false);
        struct LateFree;

        impl Drop for LateFree {
            fn drop(&mut self) {
                let ptr = core::ptr::without_provenance_mut(0x4000);
                crate::on_free(ptr, FreedExtent::Block(BlockBytes::new(64)));
                AVAILABLE.store(with_state(false, |_| true), Ordering::Release);
                RAN.store(true, Ordering::Release);
            }
        }

        std::thread_local! {
            static LATE: LateFree = const { LateFree };
        }
        let _lock = crate::tests::lock_profiler_state();
        crate::reset_profiler_for_testing();
        crate::enable_leak_detector();
        std::thread::spawn(|| {
            // Register first so LIFO teardown calls us after later TLS users.
            LATE.with(|_| {});
            let ptr = core::ptr::without_provenance_mut(0x4000);
            crate::on_alloc(ptr, RequestedBytes::new(64));
            assert!(crate::has_free_work(ptr.addr()));
        })
        .join()
        .expect("worker must terminate normally");
        assert!(RAN.load(Ordering::Acquire));
        let available = AVAILABLE.load(Ordering::Acquire);
        assert_ne!(crate::has_free_work(0x4000), available);
        crate::reset_profiler_for_testing();
    }
}
