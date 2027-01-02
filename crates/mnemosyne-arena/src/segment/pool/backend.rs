//! Backend pool ownership bundles, telemetry snapshot types, and the sealed
//! [`HasSegmentPool`] association for each concrete memory backend.

use super::{GlobalHugePool, GlobalSegmentPool};
use crate::reservation_arena::GlobalReservationArena;
use mnemosyne_core::quantity::{Byte, Information, IntegerUnitError};

/// Point-in-time snapshot of [`GlobalHugePool`] counters.
///
/// All fields are individually relaxed reads; not jointly consistent.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct HugePoolStats {
    /// Huge blocks currently held in the warm cache.
    pub retained_blocks: usize,
    /// Total bytes of huge blocks in the warm cache.
    pub retained_bytes: usize,
}

impl HugePoolStats {
    /// Returns [`Self::retained_bytes`] as an exact [`Information<usize>`].
    ///
    /// # Errors
    ///
    /// Returns [`IntegerUnitError::Overflow`] if `retained_bytes * 8` overflows `usize`.
    #[inline]
    pub fn retained_bytes_info(&self) -> Result<Information<usize>, IntegerUnitError> {
        Information::<usize>::try_from_unit::<Byte>(self.retained_bytes)
    }

    /// Returns [`Self::retained_bytes`] as an exact [`Information<u64>`].
    ///
    /// # Errors
    ///
    /// Returns [`IntegerUnitError::Overflow`] if conversion to `u64` or `* 8` overflows.
    #[inline]
    pub fn retained_bytes_info_u64(&self) -> Result<Information<u64>, IntegerUnitError> {
        let bytes = u64::try_from(self.retained_bytes).map_err(|_| IntegerUnitError::Overflow)?;
        Information::<u64>::try_from_unit::<Byte>(bytes)
    }
}

/// Point-in-time snapshot of [`GlobalSegmentPool`] telemetry counters.
///
/// All fields are individually monotone-non-decreasing relaxed reads;
/// they are not jointly consistent (no single atomic snapshot).
///
/// `#[non_exhaustive]`: this snapshot has gained fields three times
/// (`reset_segments`/`reset_calls`, `oom_retries`/`oom_retry_successes`) as
/// telemetry grew, and will again — a growing counter set is exactly the
/// forward-compatibility case the attribute exists for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct SegmentPoolStats {
    /// Segments currently held in the warm cache.
    pub retained: usize,
    /// Cumulative segments returned to the OS by purge passes.
    pub purged_segments: usize,
    /// Cumulative purge-pass invocations.
    pub purge_calls: usize,
    /// Cumulative segments whose physical backing was dropped by a page-reset.
    pub reset_segments: usize,
    /// Cumulative reset-pass invocations.
    pub reset_calls: usize,
    /// Cumulative purge-and-retry attempts after a first OS allocation
    /// failure (`allocate_segment`'s OOM recovery path).
    pub oom_retries: usize,
    /// Cumulative purge-and-retry attempts whose retried allocation
    /// succeeded, a subset of `oom_retries`.
    pub oom_retry_successes: usize,
}

/// Sealed trait module to protect architectural invariants.
#[doc(hidden)]
pub mod private {
    pub trait Sealed {}
}

/// The global pools and reservation arena owned by a single memory backend.
///
/// One `const`-constructible bundle replaces per-backend separate statics: each
/// backend owns exactly one `static BackendPools`, and [`HasSegmentPool`]
/// exposes its components through default accessor methods.
pub struct BackendPools {
    segment: GlobalSegmentPool,
    orphan: GlobalSegmentPool,
    huge: GlobalHugePool,
    pub(crate) reservation_arena: GlobalReservationArena,
}

impl BackendPools {
    /// Creates a bundle of empty pools and reservation arena.
    ///
    /// Const-constructible so each backend can declare its pools as a single
    /// `static`, preserving the distinct-per-backend isolation that separate
    /// statics previously provided.
    pub const fn new() -> Self {
        Self {
            segment: GlobalSegmentPool::new(),
            orphan: GlobalSegmentPool::new(),
            huge: GlobalHugePool::new(),
            reservation_arena: GlobalReservationArena::new(),
        }
    }

    pub(crate) fn lock_all_for_fork(&self) {
        self.segment.lock_all_for_fork();
        self.orphan.lock_all_for_fork();
        self.huge.lock_all_for_fork();
    }

    /// # Safety
    ///
    /// Caller must hold all locks via [`Self::lock_all_for_fork`].
    pub(crate) unsafe fn unlock_all_for_fork(&self) {
        // SAFETY: exact reverse order of `lock_all_for_fork`.
        unsafe {
            self.huge.unlock_all_for_fork();
            self.orphan.unlock_all_for_fork();
            self.segment.unlock_all_for_fork();
        }
    }

    /// # Safety
    ///
    /// Caller must be executing in the single-threaded `pthread_atfork` child
    /// handler after [`Self::lock_all_for_fork`].
    pub(crate) unsafe fn reset_all_for_fork_child(&self) {
        // SAFETY: exact reverse order of `lock_all_for_fork`.
        unsafe {
            self.huge.reset_all_for_fork_child();
            self.orphan.reset_all_for_fork_child();
            self.segment.reset_all_for_fork_child();
        }
    }
}

impl Default for BackendPools {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// Implements [`private::Sealed`] and [`HasSegmentPool`] for a backend type,
/// associating it with a named `static BackendPools` instance.
///
/// Each backend requires exactly 5 boilerplate lines; this macro eliminates
/// the duplication across all 7 backends (35 → 7 lines + this definition).
macro_rules! impl_has_segment_pool {
    ($backend:ty, $pools_name:ident) => {
        static $pools_name: BackendPools = BackendPools::new();
        impl private::Sealed for $backend {}
        impl HasSegmentPool for $backend {
            #[inline(always)]
            fn pools() -> &'static BackendPools {
                &$pools_name
            }
        }
    };
}

/// Trait associating a memory backend with its global pools.
///
/// Implementors provide a single [`HasSegmentPool::pools`] accessor returning
/// their owned [`BackendPools`]; the individual pool accessors are supplied as
/// default methods delegating to it.
pub trait HasSegmentPool: mnemosyne_core::MemoryBackend + private::Sealed {
    /// Returns this backend's pool bundle.
    fn pools() -> &'static BackendPools;

    /// Returns the global segment pool for this backend.
    #[inline(always)]
    fn global_segment_pool() -> &'static GlobalSegmentPool {
        &Self::pools().segment
    }

    /// Returns the global orphan pool for this backend.
    #[inline(always)]
    fn global_orphan_pool() -> &'static GlobalSegmentPool {
        &Self::pools().orphan
    }

    /// Returns the global huge allocation pool for this backend.
    #[inline(always)]
    fn global_huge_pool() -> &'static GlobalHugePool {
        &Self::pools().huge
    }
}

impl_has_segment_pool!(mnemosyne_backend::DefaultBackend, DEFAULT_BACKEND_POOLS);
impl_has_segment_pool!(
    mnemosyne_backend::MemoryBackendWrapper,
    WRAPPER_BACKEND_POOLS
);
#[cfg(feature = "cuda")]
impl_has_segment_pool!(mnemosyne_backend::CudaUnifiedBackend, CUDA_BACKEND_POOLS);
#[cfg(feature = "cuda")]
impl_has_segment_pool!(mnemosyne_backend::CudaDeviceBackend, CUDA_DEVICE_POOLS);
#[cfg(feature = "cuda")]
impl_has_segment_pool!(mnemosyne_backend::CudaHbmBackend, CUDA_HBM_POOLS);
#[cfg(feature = "cuda")]
impl_has_segment_pool!(mnemosyne_backend::CudaGddrBackend, CUDA_GDDR_POOLS);
#[cfg(feature = "cuda")]
impl_has_segment_pool!(
    mnemosyne_backend::CudaHostPinnedBackend,
    CUDA_HOST_PINNED_POOLS
);

const ALL_POOL_BUNDLES: &[&BackendPools] = &[
    &DEFAULT_BACKEND_POOLS,
    &WRAPPER_BACKEND_POOLS,
    #[cfg(feature = "cuda")]
    &CUDA_BACKEND_POOLS,
    #[cfg(feature = "cuda")]
    &CUDA_DEVICE_POOLS,
    #[cfg(feature = "cuda")]
    &CUDA_HBM_POOLS,
    #[cfg(feature = "cuda")]
    &CUDA_GDDR_POOLS,
    #[cfg(feature = "cuda")]
    &CUDA_HOST_PINNED_POOLS,
];

/// Acquires every process-global pool lock in strict total order for a
/// `pthread_atfork` prepare handler.
///
/// Must be paired with [`fork_release_all_pools`] in the parent and
/// [`fork_child_release_all_pools`] in the child.
///
/// # Safety
///
/// The calling thread must not already hold any pool lock.
pub unsafe fn fork_prepare_all_pools() {
    for bundle in ALL_POOL_BUNDLES {
        bundle.lock_all_for_fork();
    }
}

/// Releases every process-global pool lock in exact reverse order of
/// [`fork_prepare_all_pools`].
///
/// Async-signal-safe (atomic stores only).
///
/// # Safety
///
/// Caller must be executing the matching `pthread_atfork` parent handler after
/// [`fork_prepare_all_pools`].
pub unsafe fn fork_release_all_pools() {
    for bundle in ALL_POOL_BUNDLES.iter().rev() {
        // SAFETY: exact reverse order of `fork_prepare_all_pools`.
        unsafe { bundle.unlock_all_for_fork() };
    }
}

/// Resets per-stack epoch reader counts and releases every process-global pool
/// lock in a forked child process.
///
/// Async-signal-safe (atomic stores only).
///
/// # Safety
///
/// Caller must be executing in the single-threaded `pthread_atfork` child
/// handler after [`fork_prepare_all_pools`].
pub unsafe fn fork_child_release_all_pools() {
    for bundle in ALL_POOL_BUNDLES.iter().rev() {
        // SAFETY: exact reverse order of `fork_prepare_all_pools`.
        unsafe { bundle.reset_all_for_fork_child() };
    }
}
