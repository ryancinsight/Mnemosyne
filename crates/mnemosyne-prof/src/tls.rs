use core::sync::atomic::Ordering;

use crate::control::SAMPLING_EPOCH;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HookPhase {
    Idle,
    Internal,
    UserCallback,
}

struct ThreadState {
    bytes_until_sample: usize,
    sampling_epoch: usize,
    phase: HookPhase,
}

impl ThreadState {
    const fn new() -> Self {
        Self {
            bytes_until_sample: 0,
            sampling_epoch: 0,
            phase: HookPhase::Idle,
        }
    }

    #[inline(always)]
    fn debit(&mut self, size: usize) -> bool {
        if self.sampling_epoch != SAMPLING_EPOCH.load(Ordering::Relaxed) {
            // Acquire the new interval only when the current budget is stale.
            self.sampling_epoch = SAMPLING_EPOCH.load(Ordering::Acquire);
            self.bytes_until_sample = 0;
        }
        if self.bytes_until_sample <= size {
            return false;
        }
        self.bytes_until_sample -= size;
        true
    }
}

#[cfg(nightly_tls_active)]
#[thread_local]
static mut THREAD_STATE: ThreadState = ThreadState::new();

#[cfg(not(nightly_tls_active))]
std::thread_local! {
    static THREAD_STATE: core::cell::UnsafeCell<ThreadState> = const {
        core::cell::UnsafeCell::new(ThreadState::new())
    };
}

/// Process-wide profiler TLS slot index, published on first use.
///
/// The raw OS-TLS FFI (key allocation, slot get/set, and the Windows x86-64 TEB
/// fast path) lives once in [`mnemosyne_core::os_tls`]; this crate owns only
/// the key and the `cfg` gate — `std_tls`/`miri`/`nightly_tls` route the
/// profiler state through `std::thread_local!` instead.
#[cfg(all(not(nightly_tls_active), not(feature = "std_tls"), not(miri)))]
static PROFILER_TLS_KEY: mnemosyne_core::os_tls::AtomicOsTlsKey =
    mnemosyne_core::os_tls::AtomicOsTlsKey::new(mnemosyne_core::os_tls::NO_KEY);
#[cfg(not(nightly_tls_active))]
#[inline(always)]
fn get_profiler_state() -> *mut ThreadState {
    #[cfg(any(feature = "std_tls", miri))]
    {
        THREAD_STATE.with(|cell| cell.get())
    }
    #[cfg(all(not(feature = "std_tls"), not(miri)))]
    {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let Some(key) = mnemosyne_core::os_tls::get_or_init_key(&PROFILER_TLS_KEY) else {
                return THREAD_STATE.with(|cell| cell.get());
            };
            // SAFETY: `key` is the profiler's own `TlsAlloc`-allocated slot index.
            let ptr = unsafe { mnemosyne_core::os_tls::read_teb_slot(key) } as *mut ThreadState;
            if !ptr.is_null() {
                ptr
            } else {
                THREAD_STATE.with(|cell| {
                    let p = cell.get();
                    // SAFETY: `key` is the profiler's allocated slot; we publish
                    // this thread's own `THREAD_STATE` cell pointer into it so
                    // future reads on this thread reuse the same state.
                    unsafe {
                        mnemosyne_core::os_tls::write_teb_slot(key, p as *mut core::ffi::c_void);
                    };
                    p
                })
            }
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            let Some(key) = mnemosyne_core::os_tls::get_or_init_key(&PROFILER_TLS_KEY) else {
                return THREAD_STATE.with(|cell| cell.get());
            };
            let ptr = mnemosyne_core::os_tls::read_value(key) as *mut ThreadState;
            if !ptr.is_null() {
                ptr
            } else {
                THREAD_STATE.with(|cell| {
                    let p = cell.get();
                    mnemosyne_core::os_tls::write_value(key, p as *mut core::ffi::c_void);
                    p
                })
            }
        }
    }
}

#[inline(always)]
fn with_state<R>(f: impl FnOnce(&mut ThreadState) -> R) -> R {
    #[cfg(nightly_tls_active)]
    let state = &raw mut THREAD_STATE;
    #[cfg(not(nightly_tls_active))]
    let state = get_profiler_state();
    // SAFETY: The pointer is to this thread's state. Every caller's closure
    // only reads or updates fields and cannot allocate or re-enter profiling.
    f(unsafe { &mut *state })
}

#[inline(always)]
pub(crate) fn should_skip_alloc_fast_path(
    size: usize,
    hook_absent: bool,
    leak_inactive: bool,
) -> bool {
    with_state(|state| {
        state.phase != HookPhase::Idle || (hook_absent && leak_inactive && state.debit(size))
    })
}

#[inline]
pub(crate) fn debit_sampling_budget(size: usize) -> bool {
    with_state(|state| state.debit(size))
}

#[inline]
pub(crate) fn set_sampling_budget(bytes: usize) {
    with_state(|state| state.bytes_until_sample = bytes);
}

pub(crate) struct HookGuard(HookPhase);

impl HookGuard {
    pub(crate) fn enter(allow_nested_free: bool) -> Option<Self> {
        with_state(|state| {
            let phase = state.phase;
            if phase == HookPhase::Idle || (allow_nested_free && phase == HookPhase::UserCallback) {
                state.phase = HookPhase::Internal;
                Some(Self(phase))
            } else {
                None
            }
        })
    }

    pub(crate) fn internal() -> Self {
        Self::replace(HookPhase::Internal)
    }

    pub(crate) fn user_callback(&self, f: impl FnOnce()) {
        let _guard = Self::replace(HookPhase::UserCallback);
        f();
    }

    pub(crate) fn is_nested(&self) -> bool {
        self.0 == HookPhase::UserCallback
    }

    fn replace(phase: HookPhase) -> Self {
        Self(with_state(|state| {
            core::mem::replace(&mut state.phase, phase)
        }))
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        with_state(|state| state.phase = self.0);
    }
}
