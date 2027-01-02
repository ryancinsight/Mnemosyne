//! Bounded lock-free pointer registries for live CUDA allocations.
//!
//! The CUDA driver owns deallocation, so the backends track only the live
//! pointers that must route back to the matching `cuMemFree*` entry point.
//! The fixed-size tables bound metadata without heap allocation. When a table
//! is full the owning backend releases the fresh driver allocation and
//! returns null from `allocate`; there is no host-allocation fallback.

use crate::backends::ptr_registry::BoundedPtrRegistry;

/// Capacity of each registry table. Registration fails (and the backend
/// returns null) once a table holds this many live pointers.
const MAX_TRACKED_CUDA_ALLOCATIONS: usize = 1024;

/// A bounded registry for tracking active CUDA allocations.
#[repr(transparent)]
pub struct CudaAllocationRegistry(BoundedPtrRegistry<MAX_TRACKED_CUDA_ALLOCATIONS>);

impl CudaAllocationRegistry {
    /// Creates an empty registry with all slots free.
    pub(super) const fn new() -> Self {
        Self(BoundedPtrRegistry::new())
    }

    /// Approximate number of live pointers currently tracked in this registry.
    #[inline]
    #[must_use]
    pub fn live_allocations(&self) -> usize {
        self.0.live_allocations()
    }

    /// Maximum number of concurrent live pointers this registry can track.
    #[inline]
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

/// Live `cuMemAllocManaged` pointers owned by `CudaUnifiedBackend`.
pub(super) static CUDA_ALLOCATIONS: CudaAllocationRegistry = CudaAllocationRegistry::new();

/// Live `cuMemAllocManaged` (device-preferred) pointers owned by
/// `CudaDeviceBackend`.
pub(super) static CUDA_DEVICE_ALLOCATIONS: CudaAllocationRegistry = CudaAllocationRegistry::new();

/// Live `cuMemHostAlloc` pointers owned by `CudaHostPinnedBackend`.
pub(super) static CUDA_HOST_PINNED_ALLOCATIONS: CudaAllocationRegistry =
    CudaAllocationRegistry::new();

/// Records `ptr` in `registry`. Returns `false` when `ptr` is null or the table is full.
#[inline]
pub(super) fn register_cuda_ptr_in(registry: &CudaAllocationRegistry, ptr: *mut u8) -> bool {
    registry.0.register(ptr)
}

/// Removes `ptr` from `registry`. Returns `false` when `ptr` is not present.
#[inline]
pub(super) fn unregister_cuda_ptr_in(registry: &CudaAllocationRegistry, ptr: *mut u8) -> bool {
    registry.0.unregister(ptr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuda_registry_forwards_register_and_unregister() {
        let registry = CudaAllocationRegistry::new();
        let mut byte = 0_u8;
        let ptr = core::ptr::from_mut(&mut byte);
        assert_eq!(registry.capacity(), MAX_TRACKED_CUDA_ALLOCATIONS);
        assert_eq!(registry.live_allocations(), 0);
        assert!(register_cuda_ptr_in(&registry, ptr));
        assert_eq!(registry.live_allocations(), 1);
        assert!(unregister_cuda_ptr_in(&registry, ptr));
        assert_eq!(registry.live_allocations(), 0);
    }
}
