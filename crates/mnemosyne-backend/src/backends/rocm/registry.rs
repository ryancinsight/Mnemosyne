//! Bounded lock-free pointer registries for live ROCm/HIP allocations.

use core::sync::atomic::{AtomicPtr, Ordering};

const MAX_TRACKED_ROCM_ALLOCATIONS: usize = 256;

const _: () = assert!(MAX_TRACKED_ROCM_ALLOCATIONS.is_power_of_two());

#[inline(always)]
fn slot_index(ptr: *mut u8) -> usize {
    let addr = ptr.addr();
    ((addr >> 21) ^ (addr >> 12)) & (MAX_TRACKED_ROCM_ALLOCATIONS - 1)
}

/// Bounded registry tracking live HIP pointers so deallocation routes back to
/// the matching runtime entry point.
pub struct RocmAllocationRegistry {
    slots: [AtomicPtr<u8>; MAX_TRACKED_ROCM_ALLOCATIONS],
}

impl RocmAllocationRegistry {
    /// Creates an empty registry with all slots free.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_TRACKED_ROCM_ALLOCATIONS],
        }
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

pub(super) fn register_rocm_ptr_in(registry: &RocmAllocationRegistry, ptr: *mut u8) -> bool {
    if ptr.is_null() {
        return false;
    }
    let start_idx = slot_index(ptr);
    for i in 0..MAX_TRACKED_ROCM_ALLOCATIONS {
        let idx = (start_idx + i) & (MAX_TRACKED_ROCM_ALLOCATIONS - 1);
        let slot = &registry.slots[idx];
        if slot.load(Ordering::Relaxed).is_null()
            && slot
                .compare_exchange(
                    core::ptr::null_mut(),
                    ptr,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
        {
            return true;
        }
    }
    false
}

pub(super) fn unregister_rocm_ptr_in(registry: &RocmAllocationRegistry, ptr: *mut u8) -> bool {
    if ptr.is_null() {
        return false;
    }
    let start_idx = slot_index(ptr);
    for i in 0..MAX_TRACKED_ROCM_ALLOCATIONS {
        let idx = (start_idx + i) & (MAX_TRACKED_ROCM_ALLOCATIONS - 1);
        let slot = &registry.slots[idx];
        if slot.load(Ordering::Acquire) == ptr
            && slot
                .compare_exchange(
                    ptr,
                    core::ptr::null_mut(),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
        {
            return true;
        }
    }
    false
}
