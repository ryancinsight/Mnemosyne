//! CUDA driver-backed memory backends with dynamic loading.
//!
//! `allocate` returns null when the NVIDIA driver is unavailable, when the
//! driver allocation call fails, or when the backend's bounded allocation
//! registry is full (the fresh driver allocation is released before
//! returning). There is no host-allocation fallback in these backends;
//! callers select an alternative backend explicitly.
//!
//! Module layout, one concern per leaf:
//!
//! - `loader`: driver library loading (cached handle), symbol resolution,
//!   and the one-time atomic initialization state machine.
//! - `registry`: bounded lock-free registries of live CUDA pointers.
//! - `context`: temporary CUDA context helpers for tests and probes.
//! - `veh` (Windows only): vectored-exception isolation of the `cuInit`
//!   probe.
//! - `ops`: shared allocate/deallocate driver (`CudaAllocOps`), managed FFI
//!   wrappers, backend implementation macros, and `is_cuda_available`.
//! - `unified`, `device`, and `pinned`: the concrete `MemoryBackend` impls,
//!   expressed as thin zero-sized strategies over `CudaAllocOps`,
//!   monomorphized per backend with no dynamic dispatch.

mod context;
mod device;
mod loader;
mod ops;
mod pinned;
mod registry;
mod unified;
#[cfg(target_family = "windows")]
mod veh;

pub use context::{create_temp_context, destroy_temp_context};
pub use device::{
    CudaDeviceBackend, CudaGddrBackend, CudaHbmBackend, preferred_cuda_device,
    set_preferred_cuda_device,
};
pub use ops::is_cuda_available;
pub use pinned::CudaHostPinnedBackend;
pub use registry::CudaAllocationRegistry;
pub use unified::CudaUnifiedBackend;
