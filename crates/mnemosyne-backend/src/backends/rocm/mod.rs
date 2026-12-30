//! AMD ROCm/HIP dynamically loaded memory backends (`no_std`).
//!
//! `allocate` returns null when the HIP runtime is absent, fails, or when the
//! bounded allocation registry is full. There is no host-allocation fallback.

mod device;
mod loader;
mod registry;

pub use device::{
    RocmDeviceBackend, RocmGddrBackend, RocmHbmBackend, RocmHostPinnedBackend, is_rocm_available,
    preferred_rocm_device, set_preferred_rocm_device,
};
pub use registry::RocmAllocationRegistry;
