//! Restore the core 0.3 trait bound for consumers of backend 0.6.
//!
//! Both traits use the same primitive arguments and safety contracts. Keep
//! one implementation of every operation, including CUDA registry lookups.

use crate::{
    CudaDeviceBackend, CudaGddrBackend, CudaHbmBackend, CudaHostPinnedBackend, CudaUnifiedBackend,
    DefaultBackend, MemoryBackendWrapper,
};
use mnemosyne_core::MemoryBackend as Current;
use mnemosyne_core_03::MemoryBackend as Legacy;

// Each version of core owns its own option static. Avoid temporarily
// changing the current core's preference, which would race other callers.
#[cfg(unix)]
unsafe fn map_legacy(size: usize) -> *mut u8 {
    // SAFETY: the caller supplies a nonzero, page-aligned length.
    unsafe { DefaultBackend::map_pages(size, &mnemosyne_core_03::options::ENABLE_HUGEPAGE_HINT) }
}

#[cfg(unix)]
unsafe fn map_legacy_accounted(size: usize) -> *mut u8 {
    // SAFETY: identical length contract to the underlying mapping.
    let ptr = unsafe { map_legacy(size) };
    crate::mapping::account_mapping(ptr, size)
}

macro_rules! legacy_backend {
    ($backend:ty) => {
        legacy_backend!($backend, <$backend as Current>::allocate);
    };
    ($backend:ty, $allocate:expr) => {
        impl Legacy for $backend {
            const SUPPORTS_PAGE_RESET: bool = <Self as Current>::SUPPORTS_PAGE_RESET;
            const SUPPORTS_MAKE_GUARD: bool = <Self as Current>::SUPPORTS_MAKE_GUARD;
            const SUPPORTS_DECOMMIT: bool = <Self as Current>::SUPPORTS_DECOMMIT;
            const ENABLE_CPU_CACHE: bool = <Self as Current>::ENABLE_CPU_CACHE;

            #[inline]
            unsafe fn allocate(size: usize) -> *mut u8 {
                // SAFETY: both contracts require a nonzero, page-aligned length.
                unsafe { ($allocate)(size) }
            }

            #[inline]
            unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
                // SAFETY: same backend, live base pointer and original length.
                unsafe { <Self as Current>::deallocate(ptr, size) }
            }

            #[inline]
            unsafe fn page_reset(ptr: *mut u8, size: usize) -> bool {
                // SAFETY: the caller guarantees a mapped, page-aligned range.
                unsafe { <Self as Current>::page_reset(ptr, size) }
            }

            #[inline]
            unsafe fn make_guard(ptr: *mut u8, size: usize) -> bool {
                // SAFETY: the caller guarantees an aligned range free of live data.
                unsafe { <Self as Current>::make_guard(ptr, size) }
            }

            #[inline]
            unsafe fn decommit(ptr: *mut u8, size: usize) -> bool {
                // SAFETY: the caller guarantees an aligned range free of live data.
                unsafe { <Self as Current>::decommit(ptr, size) }
            }
        }
    };
}

#[cfg(unix)]
legacy_backend!(DefaultBackend, map_legacy);
#[cfg(unix)]
legacy_backend!(MemoryBackendWrapper, map_legacy_accounted);
#[cfg(not(unix))]
legacy_backend!(DefaultBackend);
#[cfg(not(unix))]
legacy_backend!(MemoryBackendWrapper);
legacy_backend!(CudaDeviceBackend);
legacy_backend!(CudaGddrBackend);
legacy_backend!(CudaHbmBackend);
legacy_backend!(CudaHostPinnedBackend);
legacy_backend!(CudaUnifiedBackend);
