//! Shared CUDA allocate/deallocate driver, managed-memory FFI wrappers,
//! backend implementation macros, and driver availability probe.

use core::ffi::c_void;
use core::sync::atomic::Ordering;

use super::loader;
use super::registry::{CudaAllocationRegistry, register_cuda_ptr_in, unregister_cuda_ptr_in};

/// Zero-sized strategy surface for the shared CUDA allocate/deallocate
/// driver.
///
/// Each backend supplies its registry, its resolved driver entry points, and
/// the raw allocation/release calls; [`cuda_allocate`] and
/// [`cuda_deallocate`] own the shared allocate → register → post-register /
/// rollback and unregister → free control flow once.
pub(super) trait CudaAllocOps {
    /// Registry tracking this backend's live pointers.
    fn registry() -> &'static CudaAllocationRegistry;

    /// Resolved allocation entry point, or null while the driver is
    /// unavailable.
    fn alloc_sym() -> *mut c_void;

    /// Resolved release entry point, or null while the driver is unavailable.
    fn free_sym() -> *mut c_void;

    /// Calls the raw driver allocation entry point. Returns null on failure.
    ///
    /// # Safety
    ///
    /// `alloc_sym` must be this strategy's resolved, non-null allocation
    /// export; `size` must satisfy the `MemoryBackend::allocate` contract.
    unsafe fn raw_alloc(alloc_sym: *mut c_void, size: usize) -> *mut u8;

    /// Calls the raw driver release entry point and returns the driver
    /// status (0 = success).
    ///
    /// # Safety
    ///
    /// `free_sym` must be this strategy's resolved, non-null release export
    /// and `ptr` must be a live allocation produced by [`Self::raw_alloc`].
    unsafe fn raw_free(free_sym: *mut c_void, ptr: *mut u8) -> core::ffi::c_int;

    /// Hook invoked after successful registration (e.g. placement advice).
    /// The default does nothing.
    ///
    /// # Safety
    ///
    /// `ptr` must be a live allocation of `size` bytes produced by
    /// [`Self::raw_alloc`].
    #[inline]
    unsafe fn post_register(_ptr: *mut u8, _size: usize) {}
}

/// Shared allocate driver: initialize → resolve entry points → raw allocate
/// → register → post-register hook, rolling the raw allocation back when the
/// registry is full. Returns null on any failure.
///
/// # Safety
///
/// `size` must satisfy the `MemoryBackend::allocate` contract.
#[inline]
pub(super) unsafe fn cuda_allocate<Ops: CudaAllocOps>(size: usize) -> *mut u8 {
    if size == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `init_cuda` is safe for concurrent callers (atomic one-time
    // state machine).
    unsafe { loader::init_cuda() };
    let alloc_sym = Ops::alloc_sym();
    let free_sym = Ops::free_sym();
    if alloc_sym.is_null() || free_sym.is_null() {
        return core::ptr::null_mut();
    }

    // SAFETY: both entry points resolved non-null from the loaded driver;
    // the caller upholds the size contract.
    let ptr = unsafe { Ops::raw_alloc(alloc_sym, size) };
    if ptr.is_null() {
        return core::ptr::null_mut();
    }

    if register_cuda_ptr_in(Ops::registry(), ptr) {
        // SAFETY: `ptr` is the live allocation just produced by `raw_alloc`.
        unsafe { Ops::post_register(ptr, size) };
        return ptr;
    }

    // Registry full: this allocation cannot be tracked for release, so the
    // failure is surfaced as null after rolling the driver allocation back.
    // A nonzero rollback status leaves no recovery action here — the driver
    // owns the mapping and the allocation is already being reported failed.
    // SAFETY: `ptr` came from `raw_alloc` with the matching release export.
    let _rollback_status = unsafe { Ops::raw_free(free_sym, ptr) };
    core::ptr::null_mut()
}

/// Shared deallocate driver: unregister → raw free. Returns `false` when
/// `ptr` is not a tracked allocation of this backend or the driver reports a
/// release failure.
///
/// # Safety
///
/// `ptr` must satisfy the `MemoryBackend::deallocate` contract.
#[inline]
pub(super) unsafe fn cuda_deallocate<Ops: CudaAllocOps>(ptr: *mut u8) -> bool {
    let free_sym = Ops::free_sym();
    if free_sym.is_null() {
        return false;
    }
    if !unregister_cuda_ptr_in(Ops::registry(), ptr) {
        return false;
    }
    // SAFETY: `ptr` was registered by `cuda_allocate`, so it is a live
    // allocation from this strategy's matching allocation export.
    if unsafe { Ops::raw_free(free_sym, ptr) == 0 } {
        true
    } else {
        // Re-register so callers can retry the release later instead of
        // leaking the allocation and wedging pool purges.
        let _restored = register_cuda_ptr_in(Ops::registry(), ptr);
        false
    }
}

/// Raw `cuMemAllocManaged` call shared by the unified and device strategies.
///
/// # Safety
///
/// `alloc_sym` must be the resolved, non-null `cuMemAllocManaged` export.
pub(super) unsafe fn managed_raw_alloc(alloc_sym: *mut c_void, size: usize) -> *mut u8 {
    type CuMemAllocManagedFn = unsafe extern "system" fn(*mut u64, usize, u32) -> core::ffi::c_int;
    // SAFETY: transmute maps the verified dynamic library symbol address to a
    // function pointer with system calling convention.
    let cu_mem_alloc_managed: CuMemAllocManagedFn = unsafe { core::mem::transmute(alloc_sym) };

    let mut dptr: u64 = 0;
    // CU_MEM_ATTACH_GLOBAL = 0x01
    // SAFETY: on a zero return, the driver wrote a device pointer valid for
    // `size` bytes into `dptr`.
    let res = unsafe { cu_mem_alloc_managed(&mut dptr, size, 0x01) };
    if res == 0 {
        // Managed memory crosses FFI as a `u64` handle and is dereferenced on
        // the CPU, so `with_exposed_provenance_mut` (not `without_provenance`)
        // is intentional.
        usize::try_from(dptr).ok().filter(|&addr| addr != 0).map_or(
            core::ptr::null_mut(),
            core::ptr::with_exposed_provenance_mut,
        )
    } else {
        core::ptr::null_mut()
    }
}

/// Raw `cuMemFree` call shared by the unified and device strategies.
///
/// # Safety
///
/// `free_sym` must be the resolved, non-null `cuMemFree` export and `ptr` a
/// live `cuMemAllocManaged` allocation.
pub(super) unsafe fn managed_raw_free(free_sym: *mut c_void, ptr: *mut u8) -> core::ffi::c_int {
    type CuMemFreeFn = unsafe extern "system" fn(u64) -> core::ffi::c_int;
    // SAFETY: transmute maps the verified dynamic library symbol address to a
    // function pointer with system calling convention.
    let cu_mem_free: CuMemFreeFn = unsafe { core::mem::transmute(free_sym) };
    let Ok(dptr) = u64::try_from(ptr.addr()) else {
        return 1; // CUDA_ERROR_INVALID_VALUE
    };
    // SAFETY: `ptr` is a live managed allocation per the caller contract.
    unsafe { cu_mem_free(dptr) }
}

macro_rules! impl_device_tier_backend {
    ($backend:ty) => {
        // SAFETY: delegates to the shared device tier pool keyed by backend
        // type, preserving CUDA allocation uniqueness and release reporting.
        unsafe impl mnemosyne_core::MemoryBackend for $backend {
            const SUPPORTS_PAGE_RESET: bool = CudaDeviceBackend::SUPPORTS_PAGE_RESET;
            const SUPPORTS_MAKE_GUARD: bool = CudaDeviceBackend::SUPPORTS_MAKE_GUARD;
            const SUPPORTS_DECOMMIT: bool = CudaDeviceBackend::SUPPORTS_DECOMMIT;
            const ENABLE_CPU_CACHE: bool = CudaDeviceBackend::ENABLE_CPU_CACHE;

            /// Allocates from the shared CUDA device driver under the tier pool key.
            ///
            /// # Safety
            ///
            /// The size must be greater than zero and page-aligned.
            #[inline(always)]
            unsafe fn allocate(size: usize) -> *mut u8 {
                // SAFETY: forwarded caller contract.
                unsafe { allocate_device_tier(size) }
            }

            /// Releases a device allocation under the tier pool key.
            ///
            /// # Safety
            ///
            /// The pointer must be valid and the size must match the allocation.
            #[inline(always)]
            unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
                // SAFETY: forwarded caller contract.
                unsafe { deallocate_device_tier(ptr, size) }
            }
        }
    };
}

macro_rules! impl_cuda_memory_backend {
    ($backend:ty) => {
        // SAFETY: backed by CUDA driver allocations (with registered host
        // fallback when unavailable); reports true only when release succeeds
        // and leaves optional reset/guard/decommit flags false.
        unsafe impl mnemosyne_core::MemoryBackend for $backend {
            /// Allocates CUDA-backed memory. Returns null on failure.
            ///
            /// # Safety
            ///
            /// The size must be greater than zero and page-aligned.
            #[inline]
            unsafe fn allocate(size: usize) -> *mut u8 {
                // SAFETY: forwarded caller contract.
                unsafe { super::ops::cuda_allocate::<Self>(size) }
            }

            /// Deallocates memory allocated by this backend.
            ///
            /// # Safety
            ///
            /// The pointer must be valid and the size must match the allocation.
            #[inline]
            unsafe fn deallocate(ptr: *mut u8, _size: usize) -> bool {
                // SAFETY: forwarded caller contract.
                unsafe { super::ops::cuda_deallocate::<Self>(ptr) }
            }
        }
    };
}

pub(super) use impl_cuda_memory_backend;
pub(super) use impl_device_tier_backend;

/// Returns true if the CUDA unified memory driver was successfully resolved.
pub fn is_cuda_available() -> bool {
    // SAFETY: `init_cuda` is safe to call concurrently (atomic one-time
    // state machine).
    unsafe { loader::init_cuda() };
    !loader::CU_MEM_ALLOC_MANAGED
        .load(Ordering::Acquire)
        .is_null()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicBool;

    static TEST_REG: CudaAllocationRegistry = CudaAllocationRegistry::new();
    static FAIL_FIRST: AtomicBool = AtomicBool::new(true);
    static DUMMY_SYM: u8 = 0;

    struct FailingOnceOps;

    impl CudaAllocOps for FailingOnceOps {
        fn registry() -> &'static CudaAllocationRegistry {
            &TEST_REG
        }

        fn alloc_sym() -> *mut c_void {
            core::ptr::addr_of!(DUMMY_SYM).cast_mut().cast()
        }

        fn free_sym() -> *mut c_void {
            core::ptr::addr_of!(DUMMY_SYM).cast_mut().cast()
        }

        unsafe fn raw_alloc(_alloc_sym: *mut c_void, _size: usize) -> *mut u8 {
            core::ptr::null_mut()
        }

        unsafe fn raw_free(_free_sym: *mut c_void, _ptr: *mut u8) -> core::ffi::c_int {
            i32::from(FAIL_FIRST.swap(false, Ordering::SeqCst))
        }
    }

    #[test]
    fn cuda_deallocate_reregisters_ptr_when_driver_free_fails() {
        FAIL_FIRST.store(true, Ordering::SeqCst);
        let mut dummy = 0_u8;
        let ptr = core::ptr::addr_of_mut!(dummy);
        assert!(register_cuda_ptr_in(&TEST_REG, ptr));
        // SAFETY: mock driver never dereferences `ptr`.
        unsafe {
            assert!(!cuda_deallocate::<FailingOnceOps>(ptr));
            assert!(cuda_deallocate::<FailingOnceOps>(ptr));
            assert!(!cuda_deallocate::<FailingOnceOps>(ptr));
        }
    }
}
