//! Bounded lock-free pointer registries for live ROCm/HIP allocations.

use crate::backends::ptr_registry::BoundedPtrRegistry;

const MAX_TRACKED_ROCM_ALLOCATIONS: usize = 1024;

/// Bounded registry tracking live HIP pointers so deallocation routes back to
/// the matching runtime entry point.
#[repr(transparent)]
pub struct RocmAllocationRegistry(BoundedPtrRegistry<MAX_TRACKED_ROCM_ALLOCATIONS>);

impl RocmAllocationRegistry {
    /// Creates an empty registry with all slots free.
    #[must_use]
    pub const fn new() -> Self {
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

impl Default for RocmAllocationRegistry {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) static ROCM_DEVICE_ALLOCATIONS: RocmAllocationRegistry = RocmAllocationRegistry::new();
pub(super) static ROCM_HOST_PINNED_ALLOCATIONS: RocmAllocationRegistry =
    RocmAllocationRegistry::new();

#[inline]
pub(super) fn register_rocm_ptr_in(registry: &RocmAllocationRegistry, ptr: *mut u8) -> bool {
    registry.0.register(ptr)
}

#[inline]
pub(super) fn unregister_rocm_ptr_in(registry: &RocmAllocationRegistry, ptr: *mut u8) -> bool {
    registry.0.unregister(ptr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rocm_registry_forwards_register_and_unregister() {
        let registry = RocmAllocationRegistry::default();
        let mut byte = 0_u8;
        let ptr = core::ptr::from_mut(&mut byte);
        assert_eq!(registry.capacity(), MAX_TRACKED_ROCM_ALLOCATIONS);
        assert_eq!(registry.live_allocations(), 0);
        assert!(register_rocm_ptr_in(&registry, ptr));
        assert_eq!(registry.live_allocations(), 1);
        assert!(unregister_rocm_ptr_in(&registry, ptr));
        assert_eq!(registry.live_allocations(), 0);
    }
}
