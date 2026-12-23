//! Tests for the Unix memory backend.
//!
//! A sidecar rather than an inline module: `unix.rs` is the backend, and its
//! tests were a quarter of its length. The Linux gate stays at the
//! declaration, where it was.

extern crate std;

use super::*;
use crate::recorders::backend_memory_stats;
use mnemosyne_core::MemoryBackend;

/// Serializes the hint-counter snapshots. `hugepage_hint_calls` is a
/// process-global; nextest gives each test its own process, but a plain
/// `cargo test` run shares one, where a sibling's segment-sized mapping
/// could land between a test's two reads and turn an exact delta into a
/// flake.
static HINT_COUNTER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Reads the process-global hint counter.
fn hugepage_hints() -> usize {
    backend_memory_stats().hugepage_hint_calls
}

// The hugepage hint this exercises is itself `not(miri)`, and so is the
// `SEGMENT_SIZE` import it needs, so under Miri the test would neither
// compile nor have a subject. Gated to match the code it covers.
#[cfg(not(miri))]
#[test]
fn segment_sized_allocation_survives_hugepage_hint() {
    // The MADV_HUGEPAGE hint is purely advisory: a Linux kernel that
    // ignores it must still produce a mapping that allocate/deallocate
    // can round-trip without error, and reads/writes against the
    // returned region must succeed. This regression-guards the hint
    // path against accidentally treating a benign EINVAL from the
    // advice as a fatal mapping failure.
    let _guard = HINT_COUNTER_LOCK
        .lock()
        .expect("hugepage hint counter lock was poisoned");
    let size = SEGMENT_SIZE;
    let before = hugepage_hints();
    // SAFETY: SEGMENT_SIZE is a non-zero power-of-two multiple of the
    // system page size, satisfying the allocate contract.
    let ptr = unsafe { DefaultBackend::allocate(size) };
    assert!(!ptr.is_null(), "segment-sized mapping must succeed");
    assert_eq!(
        hugepage_hints(),
        before + 1,
        "a mapping of exactly SEGMENT_SIZE must receive the hugepage hint"
    );

    // Touch the boundary bytes to confirm the entire region is mapped.
    // SAFETY: ptr covers [0, size) bytes per the allocate contract.
    unsafe {
        ptr.write_volatile(0xAA);
        ptr.add(size - 1).write_volatile(0x55);
        assert_eq!(ptr.read_volatile(), 0xAA);
        assert_eq!(ptr.add(size - 1).read_volatile(), 0x55);
    }

    // SAFETY: ptr is the exact base of the size-byte mapping.
    let released = unsafe { DefaultBackend::deallocate(ptr, size) };
    assert!(
        released,
        "munmap reported failure for segment-sized mapping"
    );
}

// The hugepage hint this exercises is itself `not(miri)`, and so is the
// `SEGMENT_SIZE` import it needs, so under Miri the test would neither
// compile nor have a subject. Gated to match the code it covers.
#[cfg(not(miri))]
#[test]
fn sub_segment_allocation_skips_hugepage_hint() {
    // Mappings smaller than SEGMENT_SIZE must not receive the hint
    // (it would be unaligned to the THP boundary and produce noise in
    // kernel logs). This test confirms the path still allocates,
    // populates the boundary bytes, and releases cleanly.
    let _guard = HINT_COUNTER_LOCK
        .lock()
        .expect("hugepage hint counter lock was poisoned");
    let size = PAGE_SIZE_FALLBACK;
    let before = hugepage_hints();
    // SAFETY: size is a non-zero multiple of the system page size.
    let ptr = unsafe { DefaultBackend::allocate(size) };
    assert!(!ptr.is_null());
    assert_eq!(
        hugepage_hints(),
        before,
        "a sub-SEGMENT_SIZE mapping must not receive the hugepage hint"
    );

    unsafe {
        ptr.write_volatile(0xAA);
        ptr.add(size - 1).write_volatile(0x55);
    }

    let released = unsafe { DefaultBackend::deallocate(ptr, size) };
    assert!(released);
}

// The hint is compiled out under Miri, so the counter cannot move there.
// Gated to match the code it covers, like its two siblings.
#[cfg(not(miri))]
#[test]
fn large_non_multiple_allocation_receives_hugepage_hint() {
    // Mappings larger than or equal to SEGMENT_SIZE that are not multiples of
    // SEGMENT_SIZE must receive the hint and round-trip correctly.
    // We use 3 MiB (which is 1.5 * SEGMENT_SIZE).
    let _guard = HINT_COUNTER_LOCK
        .lock()
        .expect("hugepage hint counter lock was poisoned");
    let size = 3 * 1024 * 1024;
    let before = hugepage_hints();
    // SAFETY: size is a non-zero multiple of the system page size.
    let ptr = unsafe { DefaultBackend::allocate(size) };
    assert!(!ptr.is_null(), "large mapping must succeed");
    assert_eq!(
        hugepage_hints(),
        before + 1,
        "a mapping above SEGMENT_SIZE must receive the hugepage hint even \
         when it is not a whole multiple of it"
    );

    unsafe {
        ptr.write_volatile(0xAA);
        ptr.add(size - 1).write_volatile(0x55);
        assert_eq!(ptr.read_volatile(), 0xAA);
        assert_eq!(ptr.add(size - 1).read_volatile(), 0x55);
    }

    // SAFETY: `ptr`/`size` are exactly what the matching `allocate`
    // returned above, and the mapping has not been released yet.
    let released = unsafe { DefaultBackend::deallocate(ptr, size) };
    assert!(
        released,
        "munmap reported failure for large non-multiple mapping"
    );
}

/// The operating-system page, not the allocator's 64 KiB page.
const PAGE_SIZE_FALLBACK: usize = mnemosyne_core::OS_PAGE_BYTES;

#[cfg(not(miri))]
#[test]
fn linux_madv_free_initial_probe_records_purged_bytes_and_only_einval_disables() {
    use core::sync::atomic::Ordering;

    assert!(is_permanent_madv_free_rejection(EINVAL));
    assert!(!is_permanent_madv_free_rejection(11)); // EAGAIN
    assert!(!is_permanent_madv_free_rejection(12)); // ENOMEM

    let _guard = HINT_COUNTER_LOCK
        .lock()
        .expect("hugepage hint counter lock was poisoned");
    let size = PAGE_SIZE_FALLBACK;
    // SAFETY: size is a non-zero multiple of the system page size.
    let ptr = unsafe { DefaultBackend::allocate(size) };
    assert!(!ptr.is_null());

    MADV_FREE_SUPPORTED.store(2, Ordering::Relaxed);
    let before = backend_memory_stats().purged_bytes;
    // SAFETY: ptr covers [0, size) and holds no live data.
    let ok = unsafe { DefaultBackend::decommit(ptr, size) };
    assert!(ok, "decommit must succeed on Linux");
    let cached = MADV_FREE_SUPPORTED.load(Ordering::Relaxed);
    if cached == 1 {
        assert_eq!(
            backend_memory_stats().purged_bytes,
            before + size,
            "first successful MADV_FREE probe must record purged_bytes"
        );
    } else {
        assert_eq!(cached, 0, "failed probe on EINVAL must cache 0");
    }

    // SAFETY: ptr is the exact base of the size-byte mapping.
    assert!(unsafe { DefaultBackend::deallocate(ptr, size) });
}

#[test]
fn linux_map_anon_matches_kernel_abi() {
    // Cross-check the `libc` value the backend maps with against the
    // kernel's uapi: 0x800 on MIPS, 0x20 everywhere else on Linux.
    #[cfg(any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "mips32r6",
        target_arch = "mips64r6"
    ))]
    assert_eq!(MAP_ANON, 0x800);
    #[cfg(not(any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "mips32r6",
        target_arch = "mips64r6"
    )))]
    assert_eq!(MAP_ANON, 0x20);
    assert_eq!(MAP_PRIVATE, 0x02);
    assert_eq!((PROT_NONE, PROT_READ, PROT_WRITE), (0, 1, 2));
    assert_eq!(
        (libc::MADV_DONTNEED, libc::MADV_FREE, libc::MADV_HUGEPAGE),
        (4, 8, 14)
    );
    #[cfg(any(target_pointer_width = "64", target_env = "musl"))]
    assert_eq!(core::mem::size_of::<libc::off_t>(), 8);
}

#[cfg(not(miri))]
#[test]
fn backend_operations_preserve_caller_errno() {
    use mnemosyne_core::os::{errno, set_errno};

    let _guard = HINT_COUNTER_LOCK
        .lock()
        .expect("hugepage hint counter lock was poisoned");
    const SENTINEL: c_int = libc::EPIPE;
    let saved = errno();

    // Segment-sized mapping exercises hint_hugepage (MADV_HUGEPAGE) on allocate
    // and full-segment MADV_DONTNEED on page_reset.
    let size = SEGMENT_SIZE;
    set_errno(SENTINEL);
    // SAFETY: SEGMENT_SIZE is a non-zero multiple of the system page size.
    let ptr = unsafe { DefaultBackend::allocate(size) };
    assert!(!ptr.is_null());
    assert_eq!(
        errno(),
        SENTINEL,
        "allocate + hint_hugepage must preserve caller errno"
    );

    // Sub-segment page_reset (exercises try_linux_madv_free / MADV_DONTNEED).
    set_errno(SENTINEL);
    // SAFETY: ptr covers [0, size) and holds no live data.
    assert!(unsafe { DefaultBackend::page_reset(ptr, PAGE_SIZE_FALLBACK) });
    assert_eq!(
        errno(),
        SENTINEL,
        "sub-segment page_reset must preserve caller errno"
    );

    // Full-segment page_reset (exercises MADV_DONTNEED).
    set_errno(SENTINEL);
    // SAFETY: ptr covers [0, size) and is SEGMENT_SIZE-aligned.
    assert!(unsafe { DefaultBackend::page_reset(ptr, size) });
    assert_eq!(
        errno(),
        SENTINEL,
        "full-segment page_reset must preserve caller errno"
    );

    // decommit (exercises try_linux_madv_free / MADV_DONTNEED).
    set_errno(SENTINEL);
    // SAFETY: ptr covers [0, PAGE_SIZE_FALLBACK) and holds no live data.
    assert!(unsafe { DefaultBackend::decommit(ptr, PAGE_SIZE_FALLBACK) });
    assert_eq!(errno(), SENTINEL, "decommit must preserve caller errno");

    // Failing mprotect (unaligned address produces EINVAL from the kernel),
    // proving ErrnoGuard actively restores errno when a syscall sets it.
    set_errno(SENTINEL);
    // SAFETY: kernel validates alignment before modifying protections and
    // returns EINVAL without invalidating the mapping.
    assert!(!unsafe { DefaultBackend::make_guard(ptr.add(1), PAGE_SIZE_FALLBACK) });
    assert_eq!(
        errno(),
        SENTINEL,
        "failing make_guard (EINVAL) must preserve caller errno"
    );

    // Succeeding make_guard.
    set_errno(SENTINEL);
    // SAFETY: ptr is page-aligned inside the active mapping.
    assert!(unsafe { DefaultBackend::make_guard(ptr, PAGE_SIZE_FALLBACK) });
    assert_eq!(
        errno(),
        SENTINEL,
        "succeeding make_guard must preserve caller errno"
    );

    // deallocate (munmap).
    set_errno(SENTINEL);
    // SAFETY: ptr is the exact base of the size-byte mapping.
    assert!(unsafe { DefaultBackend::deallocate(ptr, size) });
    assert_eq!(errno(), SENTINEL, "deallocate must preserve caller errno");

    set_errno(saved);
}
