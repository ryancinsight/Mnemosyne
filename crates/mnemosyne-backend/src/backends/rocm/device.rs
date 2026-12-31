//! ROCm/HIP `MemoryBackend` implementations with configurable device ordinal.

use core::ffi::c_void;
use core::sync::atomic::{AtomicI32, Ordering};

use mnemosyne_core::MemoryBackend;

use super::loader;
#[cfg(test)]
use super::registry::RocmAllocationRegistry;
use super::registry::{
    ROCM_DEVICE_ALLOCATIONS, ROCM_HOST_PINNED_ALLOCATIONS, register_rocm_ptr_in,
    unregister_rocm_ptr_in,
};

/// Preferred ROCm/HIP device ordinal used for `hipSetDevice` and `hipMemAdvise`.
static PREFERRED_ROCM_DEVICE: AtomicI32 = AtomicI32::new(0);

/// Set the preferred ROCm/HIP device ordinal (negative values clamp to `0`).
#[inline]
pub fn set_preferred_rocm_device(ordinal: i32) {
    PREFERRED_ROCM_DEVICE.store(ordinal.max(0), Ordering::Relaxed);
}

/// Return the currently configured preferred ROCm/HIP device ordinal.
#[inline]
#[must_use]
pub fn preferred_rocm_device() -> i32 {
    PREFERRED_ROCM_DEVICE.load(Ordering::Relaxed)
}

/// Probe whether the HIP runtime is dynamically loadable and reports at least
/// one GPU device.
#[must_use]
pub fn is_rocm_available() -> bool {
    // SAFETY: one-time atomic library initialization.
    unsafe { loader::init_rocm() };
    let count_sym = loader::HIP_GET_DEVICE_COUNT.load(Ordering::Acquire);
    let alloc_sym = loader::HIP_MALLOC_MANAGED.load(Ordering::Acquire);
    let free_sym = loader::HIP_FREE.load(Ordering::Acquire);
    if count_sym.is_null() || alloc_sym.is_null() || free_sym.is_null() {
        return false;
    }
    type HipGetDeviceCountFn = unsafe extern "C" fn(*mut core::ffi::c_int) -> core::ffi::c_int;
    // SAFETY: resolved `hipGetDeviceCount` symbol.
    let get_count: HipGetDeviceCountFn = unsafe { core::mem::transmute(count_sym) };
    let mut count: core::ffi::c_int = 0;
    // SAFETY: `count` is a valid out-pointer.
    unsafe { get_count(&mut count) == 0 && count > 0 }
}

struct HipDeviceGuard {
    previous: Option<i32>,
    set_sym: *mut c_void,
}

impl HipDeviceGuard {
    unsafe fn switch_to(target: i32) -> Option<Self> {
        let get_sym = loader::HIP_GET_DEVICE.load(Ordering::Acquire);
        let set_sym = loader::HIP_SET_DEVICE.load(Ordering::Acquire);
        if set_sym.is_null() {
            return (target == 0).then_some(Self {
                previous: None,
                set_sym,
            });
        }
        type HipGetDeviceFn = unsafe extern "C" fn(*mut core::ffi::c_int) -> core::ffi::c_int;
        type HipSetDeviceFn = unsafe extern "C" fn(core::ffi::c_int) -> core::ffi::c_int;

        let previous = if get_sym.is_null() {
            None
        } else {
            // SAFETY: resolved `hipGetDevice` symbol.
            let hip_get_device: HipGetDeviceFn = unsafe { core::mem::transmute(get_sym) };
            let mut prev: core::ffi::c_int = 0;
            // SAFETY: `prev` is a valid out-pointer.
            (unsafe { hip_get_device(&mut prev) } == 0).then_some(prev)
        };

        if previous != Some(target) {
            // SAFETY: resolved `hipSetDevice` symbol.
            let hip_set_device: HipSetDeviceFn = unsafe { core::mem::transmute(set_sym) };
            // SAFETY: `hipSetDevice` takes a device ordinal integer.
            if unsafe { hip_set_device(target) } != 0 {
                return None;
            }
        }
        Some(Self {
            previous: previous.filter(|&prev| prev != target),
            set_sym,
        })
    }
}

impl Drop for HipDeviceGuard {
    fn drop(&mut self) {
        if let Some(prev) = self.previous
            && !self.set_sym.is_null()
        {
            type HipSetDeviceFn = unsafe extern "C" fn(core::ffi::c_int) -> core::ffi::c_int;
            // SAFETY: resolved `hipSetDevice` symbol captured during `switch_to`.
            let hip_set_device: HipSetDeviceFn = unsafe { core::mem::transmute(self.set_sym) };
            let _status = unsafe { hip_set_device(prev) };
        }
    }
}

unsafe fn managed_alloc(size: usize) -> *mut u8 {
    if size == 0 {
        return core::ptr::null_mut();
    }
    unsafe { loader::init_rocm() };
    let alloc_sym = loader::HIP_MALLOC_MANAGED.load(Ordering::Acquire);
    let free_sym = loader::HIP_FREE.load(Ordering::Acquire);
    if alloc_sym.is_null() || free_sym.is_null() {
        return core::ptr::null_mut();
    }
    let device_ordinal = preferred_rocm_device();
    // SAFETY: switches thread-local active HIP device and restores on drop.
    let Some(_guard) = (unsafe { HipDeviceGuard::switch_to(device_ordinal) }) else {
        return core::ptr::null_mut();
    };
    type HipMallocManagedFn =
        unsafe extern "C" fn(*mut *mut c_void, usize, u32) -> core::ffi::c_int;
    type HipFreeFn = unsafe extern "C" fn(*mut c_void) -> core::ffi::c_int;
    type HipMemAdviseFn = unsafe extern "C" fn(*const c_void, usize, u32, i32) -> core::ffi::c_int;

    // SAFETY: resolved HIP runtime entry points.
    let hip_malloc_managed: HipMallocManagedFn = unsafe { core::mem::transmute(alloc_sym) };
    let hip_free: HipFreeFn = unsafe { core::mem::transmute(free_sym) };

    let mut ptr: *mut c_void = core::ptr::null_mut();
    // hipMemAttachGlobal = 1
    let status = unsafe { hip_malloc_managed(&mut ptr, size, 1) };
    if status != 0 || ptr.is_null() {
        return core::ptr::null_mut();
    }
    if !register_rocm_ptr_in(&ROCM_DEVICE_ALLOCATIONS, ptr.cast::<u8>()) {
        let _rollback = unsafe { hip_free(ptr) };
        return core::ptr::null_mut();
    }
    let advise_sym = loader::HIP_MEM_ADVISE.load(Ordering::Acquire);
    if !advise_sym.is_null() {
        // hipMemAdviseSetPreferredLocation = 3
        let hip_advise: HipMemAdviseFn = unsafe { core::mem::transmute(advise_sym) };
        let _advise_status = unsafe { hip_advise(ptr, size, 3, device_ordinal) };
    }
    ptr.cast::<u8>()
}

unsafe fn rocm_deallocate_with(
    registry: &super::registry::RocmAllocationRegistry,
    free_sym: *mut c_void,
    ptr: *mut u8,
    raw_free: unsafe fn(*mut c_void, *mut u8) -> core::ffi::c_int,
) -> bool {
    if free_sym.is_null() {
        return false;
    }
    if !unregister_rocm_ptr_in(registry, ptr) {
        return false;
    }
    // SAFETY: `ptr` was registered in `registry` and `free_sym` is non-null.
    if unsafe { raw_free(free_sym, ptr) == 0 } {
        true
    } else {
        let _restored = register_rocm_ptr_in(registry, ptr);
        false
    }
}

unsafe fn call_hip_free(free_sym: *mut c_void, ptr: *mut u8) -> core::ffi::c_int {
    type HipFreeFn = unsafe extern "C" fn(*mut c_void) -> core::ffi::c_int;
    // SAFETY: resolved `hipFree`/`hipHostFree` entry point.
    let hip_free: HipFreeFn = unsafe { core::mem::transmute(free_sym) };
    // SAFETY: caller provides a live allocation matching `free_sym`.
    unsafe { hip_free(ptr.cast::<c_void>()) }
}

unsafe fn managed_free(ptr: *mut u8) -> bool {
    let free_sym = loader::HIP_FREE.load(Ordering::Acquire);
    // SAFETY: `ROCM_DEVICE_ALLOCATIONS` pairs with `HIP_FREE`.
    unsafe { rocm_deallocate_with(&ROCM_DEVICE_ALLOCATIONS, free_sym, ptr, call_hip_free) }
}

unsafe fn pinned_alloc(size: usize) -> *mut u8 {
    if size == 0 {
        return core::ptr::null_mut();
    }
    unsafe { loader::init_rocm() };
    let alloc_sym = loader::HIP_HOST_MALLOC.load(Ordering::Acquire);
    let free_sym = loader::HIP_HOST_FREE.load(Ordering::Acquire);
    if alloc_sym.is_null() || free_sym.is_null() {
        return core::ptr::null_mut();
    }
    let device_ordinal = preferred_rocm_device();
    // SAFETY: switches thread-local active HIP device and restores on drop.
    let Some(_guard) = (unsafe { HipDeviceGuard::switch_to(device_ordinal) }) else {
        return core::ptr::null_mut();
    };
    type HipHostMallocFn = unsafe extern "C" fn(*mut *mut c_void, usize, u32) -> core::ffi::c_int;
    type HipHostFreeFn = unsafe extern "C" fn(*mut c_void) -> core::ffi::c_int;
    // SAFETY: resolved HIP host-pinned entry points.
    let hip_host_malloc: HipHostMallocFn = unsafe { core::mem::transmute(alloc_sym) };
    let hip_host_free: HipHostFreeFn = unsafe { core::mem::transmute(free_sym) };

    let mut ptr: *mut c_void = core::ptr::null_mut();
    // hipHostMallocMapped = 0x02
    let status = unsafe { hip_host_malloc(&mut ptr, size, 0x02) };
    if status != 0 || ptr.is_null() {
        return core::ptr::null_mut();
    }
    if !register_rocm_ptr_in(&ROCM_HOST_PINNED_ALLOCATIONS, ptr.cast::<u8>()) {
        let _rollback = unsafe { hip_host_free(ptr) };
        return core::ptr::null_mut();
    }
    ptr.cast::<u8>()
}

unsafe fn pinned_free(ptr: *mut u8) -> bool {
    let free_sym = loader::HIP_HOST_FREE.load(Ordering::Acquire);
    // SAFETY: `ROCM_HOST_PINNED_ALLOCATIONS` pairs with `HIP_HOST_FREE`.
    unsafe { rocm_deallocate_with(&ROCM_HOST_PINNED_ALLOCATIONS, free_sym, ptr, call_hip_free) }
}

/// Zero-sized ROCm/HIP device-memory backend (`hipMallocManaged` + preferred location).
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct RocmDeviceBackend;

/// Zero-sized ROCm/HIP HBM-tier pool identity backend.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct RocmHbmBackend;

/// Zero-sized ROCm/HIP GDDR-tier pool identity backend.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct RocmGddrBackend;

/// Zero-sized ROCm/HIP page-locked host DMA staging backend (`hipHostMalloc`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct RocmHostPinnedBackend;

macro_rules! impl_rocm_device_backend {
    ($ty:ty) => {
        // SAFETY: allocates unique managed HIP mappings registered in
        // `ROCM_DEVICE_ALLOCATIONS`, returns null on failure or `size == 0`,
        // reports `true` only when `hipFree` confirms release, and leaves
        // optional reset/guard/decommit capability constants `false`.
        unsafe impl MemoryBackend for $ty {
            #[inline]
            unsafe fn allocate(size: usize) -> *mut u8 {
                // SAFETY: caller upholds `MemoryBackend::allocate` contract.
                unsafe { managed_alloc(size) }
            }

            #[inline]
            unsafe fn deallocate(ptr: *mut u8, _size: usize) -> bool {
                // SAFETY: caller upholds `MemoryBackend::deallocate` contract.
                unsafe { managed_free(ptr) }
            }
        }
    };
}

impl_rocm_device_backend!(RocmDeviceBackend);
impl_rocm_device_backend!(RocmHbmBackend);
impl_rocm_device_backend!(RocmGddrBackend);

// SAFETY: allocates unique page-locked HIP host mappings registered in
// `ROCM_HOST_PINNED_ALLOCATIONS`, returns null on failure or `size == 0`,
// reports `true` only when `hipHostFree` confirms release, and leaves optional
// reset/guard/decommit capability constants `false`.
unsafe impl MemoryBackend for RocmHostPinnedBackend {
    #[inline]
    unsafe fn allocate(size: usize) -> *mut u8 {
        // SAFETY: caller upholds `MemoryBackend::allocate` contract.
        unsafe { pinned_alloc(size) }
    }

    #[inline]
    unsafe fn deallocate(ptr: *mut u8, _size: usize) -> bool {
        // SAFETY: caller upholds `MemoryBackend::deallocate` contract.
        unsafe { pinned_free(ptr) }
    }
}

const _: () = assert!(
    core::mem::size_of::<RocmDeviceBackend>() == 0
        && core::mem::size_of::<RocmHbmBackend>() == 0
        && core::mem::size_of::<RocmGddrBackend>() == 0
        && core::mem::size_of::<RocmHostPinnedBackend>() == 0
        && core::mem::align_of::<RocmDeviceBackend>() == 1
        && core::mem::align_of::<RocmHbmBackend>() == 1
        && core::mem::align_of::<RocmGddrBackend>() == 1
        && core::mem::align_of::<RocmHostPinnedBackend>() == 1
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_rocm_device_clamps_negative_ordinals() {
        set_preferred_rocm_device(-3);
        assert_eq!(preferred_rocm_device(), 0);
        set_preferred_rocm_device(2);
        assert_eq!(preferred_rocm_device(), 2);
        set_preferred_rocm_device(0);
    }

    #[test]
    fn rocm_registry_registers_and_unregisters_uniquely() {
        let reg = RocmAllocationRegistry::new();
        let mut dummy = 0_u8;
        let ptr = core::ptr::addr_of_mut!(dummy);
        assert!(register_rocm_ptr_in(&reg, ptr));
        assert!(unregister_rocm_ptr_in(&reg, ptr));
        assert!(!unregister_rocm_ptr_in(&reg, ptr));
    }

    #[test]
    fn rocm_deallocate_preserves_registration_on_null_or_failed_free() {
        use core::sync::atomic::AtomicBool;
        static FAIL_FIRST: AtomicBool = AtomicBool::new(true);
        unsafe fn mock_free(_sym: *mut c_void, _ptr: *mut u8) -> core::ffi::c_int {
            i32::from(FAIL_FIRST.swap(false, Ordering::SeqCst))
        }

        FAIL_FIRST.store(true, Ordering::SeqCst);
        let reg = RocmAllocationRegistry::new();
        let mut dummy = 0_u8;
        let ptr = core::ptr::addr_of_mut!(dummy);
        let sym = core::ptr::addr_of_mut!(dummy).cast::<c_void>();
        assert!(register_rocm_ptr_in(&reg, ptr));
        // SAFETY: mock free never dereferences `sym` or `ptr`.
        unsafe {
            assert!(!rocm_deallocate_with(
                &reg,
                core::ptr::null_mut(),
                ptr,
                mock_free
            ));
            assert!(!rocm_deallocate_with(&reg, sym, ptr, mock_free));
            assert!(rocm_deallocate_with(&reg, sym, ptr, mock_free));
            assert!(!rocm_deallocate_with(&reg, sym, ptr, mock_free));
        }
    }
}
