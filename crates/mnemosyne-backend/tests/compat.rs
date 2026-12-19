//! Exercise both public trait identities in a single downstream crate.

use mnemosyne_backend::{
    CudaDeviceBackend, CudaGddrBackend, CudaHbmBackend, CudaHostPinnedBackend, CudaUnifiedBackend,
    DefaultBackend, MemoryBackendWrapper,
};
use mnemosyne_core::MemoryBackend as Current;
use mnemosyne_core_03::MemoryBackend as Legacy;

fn check_capabilities<B: Legacy + Current>() {
    assert_eq!(
        <B as Legacy>::SUPPORTS_PAGE_RESET,
        <B as Current>::SUPPORTS_PAGE_RESET
    );
    assert_eq!(
        <B as Legacy>::SUPPORTS_MAKE_GUARD,
        <B as Current>::SUPPORTS_MAKE_GUARD
    );
    assert_eq!(
        <B as Legacy>::SUPPORTS_DECOMMIT,
        <B as Current>::SUPPORTS_DECOMMIT
    );
    assert_eq!(
        <B as Legacy>::ENABLE_CPU_CACHE,
        <B as Current>::ENABLE_CPU_CACHE
    );
}

#[test]
fn all_backends_support_both_core_versions() {
    check_capabilities::<DefaultBackend>();
    check_capabilities::<MemoryBackendWrapper>();
    check_capabilities::<CudaDeviceBackend>();
    check_capabilities::<CudaGddrBackend>();
    check_capabilities::<CudaHbmBackend>();
    check_capabilities::<CudaHostPinnedBackend>();
    check_capabilities::<CudaUnifiedBackend>();
}

#[test]
fn legacy_mappings_use_the_callers_options() {
    // Only this test maps memory in this integration test process.
    use core::sync::atomic::Ordering;
    use mnemosyne_backend::backend_memory_stats;
    use mnemosyne_core_03::options::ENABLE_HUGEPAGE_HINT;

    const SIZE: usize = mnemosyne_core_03::constants::SEGMENT_SIZE;
    let original = ENABLE_HUGEPAGE_HINT.swap(false, Ordering::Relaxed);
    let before = backend_memory_stats().hugepage_hint_calls;
    for enabled in [false, true] {
        ENABLE_HUGEPAGE_HINT.store(enabled, Ordering::Relaxed);
        // SAFETY: one segment is nonzero and page-aligned on all supported hosts.
        let ptr = unsafe { <MemoryBackendWrapper as Legacy>::allocate(SIZE) };
        assert!(!ptr.is_null());
        // SAFETY: this is the original live mapping and its exact length.
        assert!(unsafe { <MemoryBackendWrapper as Legacy>::deallocate(ptr, SIZE) });
        let hinted = enabled && cfg!(all(target_os = "linux", not(miri)));
        assert_eq!(
            backend_memory_stats().hugepage_hint_calls,
            before + usize::from(hinted)
        );
    }
    ENABLE_HUGEPAGE_HINT.store(original, Ordering::Relaxed);
}
