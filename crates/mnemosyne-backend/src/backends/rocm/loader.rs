//! Dynamic loading of the AMD HIP runtime library (`libamdhip64` / `amdhip64.dll`).

use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, AtomicU8, Ordering};

#[cfg(any(target_family = "windows", target_family = "unix"))]
use core::ffi::c_char;

#[cfg(target_family = "windows")]
unsafe extern "system" {
    fn LoadLibraryA(lpLibFileName: *const c_char) -> *mut c_void;
    fn GetProcAddress(hModule: *mut c_void, lpProcName: *const c_char) -> *mut c_void;
    fn SwitchToThread() -> i32;
}

#[cfg(target_family = "unix")]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: core::ffi::c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn sched_yield() -> core::ffi::c_int;
}

#[cfg(target_family = "unix")]
const RTLD_LAZY: core::ffi::c_int = 1;

static HIP_LIB: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(super) static HIP_GET_DEVICE_COUNT: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(super) static HIP_GET_DEVICE: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(super) static HIP_SET_DEVICE: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(super) static HIP_MALLOC_MANAGED: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(super) static HIP_FREE: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(super) static HIP_HOST_MALLOC: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(super) static HIP_HOST_FREE: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(super) static HIP_MEM_ADVISE: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());

static HIP_INIT_STATE: AtomicU8 = AtomicU8::new(HIP_UNINITIALIZED);
const HIP_UNINITIALIZED: u8 = 0;
const HIP_INITIALIZING: u8 = 1;
const HIP_INITIALIZED: u8 = 2;
const INIT_SPIN_LIMIT: u32 = 1024;

#[cfg(any(target_family = "windows", target_family = "unix"))]
unsafe fn resolve_sym(lib: *mut c_void, name: &core::ffi::CStr) -> *mut c_void {
    #[cfg(target_family = "windows")]
    {
        // SAFETY: `lib` is a loaded module handle and `name` is NUL-terminated.
        unsafe { GetProcAddress(lib, name.as_ptr()) }
    }
    #[cfg(target_family = "unix")]
    {
        // SAFETY: `lib` is a loaded shared-object handle and `name` is NUL-terminated.
        unsafe { dlsym(lib, name.as_ptr()) }
    }
}

unsafe fn hip_library() -> *mut c_void {
    let cached = HIP_LIB.load(Ordering::Acquire);
    if !cached.is_null() {
        return cached;
    }

    let lib: *mut c_void = {
        #[cfg(target_family = "windows")]
        {
            let candidates = [c"amdhip64_7.dll", c"amdhip64_6.dll", c"amdhip64.dll"];
            let mut found = core::ptr::null_mut();
            for candidate in candidates {
                // SAFETY: each candidate is a valid NUL-terminated library filename.
                let ptr = unsafe { LoadLibraryA(candidate.as_ptr()) };
                if !ptr.is_null() {
                    found = ptr;
                    break;
                }
            }
            found
        }
        #[cfg(target_family = "unix")]
        {
            let candidates = [
                c"libamdhip64.so.7",
                c"libamdhip64.so.6",
                c"libamdhip64.so",
                c"libamdhip64.so.5",
            ];
            let mut found = core::ptr::null_mut();
            for candidate in candidates {
                // SAFETY: each candidate is a valid NUL-terminated string.
                let ptr = unsafe { dlopen(candidate.as_ptr(), RTLD_LAZY) };
                if !ptr.is_null() {
                    found = ptr;
                    break;
                }
            }
            found
        }
        #[cfg(not(any(target_family = "windows", target_family = "unix")))]
        {
            core::ptr::null_mut()
        }
    };

    if lib.is_null() {
        return core::ptr::null_mut();
    }
    match HIP_LIB.compare_exchange(
        core::ptr::null_mut(),
        lib,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => lib,
        Err(winner) => winner,
    }
}

/// Perform one-time dynamic loading and symbol resolution for the HIP runtime.
///
/// # Safety
///
/// Performs OS dynamic library loading (`dlopen` / `LoadLibraryA`).
pub(super) unsafe fn init_rocm() {
    if HIP_INIT_STATE.load(Ordering::Acquire) == HIP_INITIALIZED {
        return;
    }
    if HIP_INIT_STATE
        .compare_exchange(
            HIP_UNINITIALIZED,
            HIP_INITIALIZING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        let mut spins = 0_u32;
        while HIP_INIT_STATE.load(Ordering::Acquire) == HIP_INITIALIZING {
            if spins < INIT_SPIN_LIMIT {
                core::hint::spin_loop();
                spins += 1;
            } else {
                // SAFETY: `SwitchToThread` takes no arguments and safely yields the calling thread.
                #[cfg(target_family = "windows")]
                unsafe {
                    let _ = SwitchToThread();
                }
                // SAFETY: `sched_yield` takes no arguments and safely yields the calling thread.
                #[cfg(target_family = "unix")]
                unsafe {
                    let _ = sched_yield();
                }
            }
        }
        return;
    }

    // SAFETY: called at most once by the CAS winner.
    let lib = unsafe { hip_library() };
    #[cfg(any(target_family = "windows", target_family = "unix"))]
    if !lib.is_null() {
        type HipInitFn = unsafe extern "C" fn(u32) -> core::ffi::c_int;
        // SAFETY: symbol resolution against loaded HIP runtime handle.
        let init_sym = unsafe { resolve_sym(lib, c"hipInit") };
        let ok = if init_sym.is_null() {
            true
        } else {
            // SAFETY: `hipInit(0)` takes a single `u32` flags argument.
            let hip_init: HipInitFn = unsafe { core::mem::transmute(init_sym) };
            unsafe { hip_init(0) == 0 }
        };
        if ok {
            // SAFETY: resolving documented HIP runtime C entry points.
            unsafe {
                HIP_GET_DEVICE_COUNT
                    .store(resolve_sym(lib, c"hipGetDeviceCount"), Ordering::Release);
                HIP_GET_DEVICE.store(resolve_sym(lib, c"hipGetDevice"), Ordering::Release);
                HIP_SET_DEVICE.store(resolve_sym(lib, c"hipSetDevice"), Ordering::Release);
                HIP_MALLOC_MANAGED.store(resolve_sym(lib, c"hipMallocManaged"), Ordering::Release);
                HIP_FREE.store(resolve_sym(lib, c"hipFree"), Ordering::Release);
                HIP_HOST_MALLOC.store(resolve_sym(lib, c"hipHostMalloc"), Ordering::Release);
                HIP_HOST_FREE.store(resolve_sym(lib, c"hipHostFree"), Ordering::Release);
                HIP_MEM_ADVISE.store(resolve_sym(lib, c"hipMemAdvise"), Ordering::Release);
            }
        }
    }
    let _ = lib;
    HIP_INIT_STATE.store(HIP_INITIALIZED, Ordering::Release);
}
