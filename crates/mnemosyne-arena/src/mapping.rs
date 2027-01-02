//! Backend mappings paired with their chunk-registry entries (ADR 0012).
//!
//! Every mapping the arena takes from `B` is registered in
//! [`registry`](mnemosyne_core::types::segment::registry) before any block in
//! it is handed out, and unregistered before it is released, so the free path
//! can always rebuild metadata pointers from the mapping's own provenance.

use mnemosyne_backend::DefaultBackend;
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::types::segment::registry::{self, LEAF_BYTES, RegistrationError};

/// Maps `len` bytes from `B` and registers them; null when either step fails.
///
/// # Safety
///
/// As `B::allocate`; the result must be released only through [`unmap`].
pub(crate) unsafe fn map<B: MemoryBackend>(len: usize) -> *mut u8 {
    // SAFETY: forwarded — the caller upholds `B::allocate`'s contract.
    unsafe { register_fresh::<B>(B::allocate(len), len) }
}

/// As [`map`], through `B::allocate_unadvised`: the caller names the range
/// worth backing with huge pages itself.
///
/// # Safety
///
/// As [`map`].
pub(crate) unsafe fn map_unadvised<B: MemoryBackend>(len: usize) -> *mut u8 {
    // SAFETY: forwarded — the caller upholds `B::allocate`'s contract.
    unsafe { register_fresh::<B>(B::allocate_unadvised(len), len) }
}

/// Maps `len` bytes of explicit large/huge OS pages from `B` and registers
/// them in the chunk registry; returns null when unavailable or registration fails.
///
/// # Safety
///
/// `len` must be greater than zero and page-aligned; the result must be
/// released only through [`unmap`].
pub(crate) unsafe fn map_huge_os_pages<B: MemoryBackend>(len: usize, prefer_1gib: bool) -> *mut u8 {
    // SAFETY: forwarded — caller upholds `B::allocate_huge_os_pages`'s contract.
    unsafe { register_fresh::<B>(B::allocate_huge_os_pages(len, prefer_1gib), len) }
}

/// Registers a fresh mapping, releasing it again when registration fails.
///
/// # Safety
///
/// `mapping` must be null or a `len`-byte mapping just returned by `B`, unused
/// and unregistered.
unsafe fn register_fresh<B: MemoryBackend>(mapping: *mut u8, len: usize) -> *mut u8 {
    if mapping.is_null() {
        return mapping;
    }
    // SAFETY: `mapping` is the fresh, unregistered `len`-byte mapping above.
    match unsafe { register(mapping, len) } {
        Ok(()) => mapping,
        Err(_) => {
            // SAFETY: `mapping` is `B`'s `len`-byte mapping and was never used.
            // If `B` refuses rollback release, the unused unregistered mapping
            // leaks with no live block handed out and no further recovery path.
            let _released = unsafe { B::deallocate(mapping, len) };
            core::ptr::null_mut()
        }
    }
}

/// Unregisters a mapping from [`map`] and releases it to `B`.
///
/// A release `B` refuses leaves the mapping live, so it is registered again
/// and stays reachable from the free path.
///
/// # Safety
///
/// `mapping`/`len` must match a single live call to [`map`], must not be
/// unmapped more than once, and no block inside the mapping may be freed
/// concurrently with `unmap` (including during the unregistered window if `B`
/// refuses release) or after a successful release.
pub(crate) unsafe fn unmap<B: MemoryBackend>(mapping: *mut u8, len: usize) -> bool {
    // SAFETY: `mapping`/`len` came from a single live `map` call with no
    // concurrent or subsequent frees.
    unsafe { registry::unregister_mapping(mapping, len) };
    // SAFETY: forwarded — `mapping` came from `B::allocate(len)`.
    let released = unsafe { B::deallocate(mapping, len) };
    if !released {
        // SAFETY: `B` refused release so `mapping` is still live and, after
        // the unregister above, unregistered.
        unsafe { reregister_or_abort(mapping, len) };
    }
    released
}

/// Re-registers a live mapping after a refused release, or aborts.
///
/// # Safety
///
/// `mapping`/`len` must be a live, currently unregistered backend mapping.
#[cold]
#[inline(never)]
unsafe fn reregister_or_abort(mapping: *mut u8, len: usize) {
    // SAFETY: forwarded from caller.
    if unsafe { register(mapping, len) }.is_err() {
        mnemosyne_core::abort::abort_on_corruption(
            "a retained mapping could not be re-registered after a refused release",
        );
    }
}

/// Registers a test fixture's live `len`-byte mapping that did not come from
/// [`map`], taking leaves from the global allocator.
///
/// # Safety
///
/// As [`registry::register_mapping`] for `mapping`/`len`.
#[cfg(test)]
pub(crate) unsafe fn register_fixture_mapping(mapping: *mut u8, len: usize) {
    let leaf_layout = std::alloc::Layout::from_size_align(
        LEAF_BYTES,
        align_of::<core::sync::atomic::AtomicPtr<u8>>(),
    )
    .expect("a leaf is a positive multiple of the atomic pointer alignment");
    // SAFETY: leaves come from the global allocator and stay installed for the
    // test process; a leaf the registry does not install is freed at once.
    unsafe {
        registry::register_mapping(
            mapping,
            len,
            || std::alloc::alloc(leaf_layout),
            |leaf| std::alloc::dealloc(leaf, leaf_layout),
        )
    }
    .expect("a fixture mapping lies inside the registry's address range");
}

const _: () = assert!(
    LEAF_BYTES > 0 && LEAF_BYTES.is_multiple_of(mnemosyne_core::constants::OS_PAGE_BYTES),
    "registry leaf size must be a positive multiple of OS_PAGE_BYTES"
);

/// Registers `mapping[..len]`, taking registry leaves from the host's
/// [`DefaultBackend`].
///
/// Leaves outlive every mapping they index, so they never come from the
/// mapping's own backend: a device backend's memory (CUDA host-pinned or
/// managed) dies with its context, which would leave a dangling leaf in the
/// process-wide root. Using `DefaultBackend` directly (not
/// `MemoryBackendWrapper`) keeps permanent leaf bytes accounted under
/// `registry::installed_leaf_bytes()` rather than `current_mapped_bytes`.
///
/// # Safety
///
/// As [`registry::register_mapping`] for `mapping`/`len`.
#[inline(never)]
unsafe fn register(mapping: *mut u8, len: usize) -> Result<(), RegistrationError> {
    // SAFETY: leaves are fresh host mappings of `LEAF_BYTES` (128 KiB on 64-bit,
    // matching Windows granularity multiples and below the 2 MiB THP-hint threshold;
    // 16 KiB on 32-bit, where wasm32 rounds alignment to 64 KiB) that satisfy
    // `align_of::<AtomicPtr<u8>>()`. Installed leaves stay live for the process;
    // a leaf losing the install race is immediately returned to `DefaultBackend`.
    // Unix `munmap` / Windows `VirtualFree` cannot fail on a freshly allocated
    // leaf (avoiding debug-assert unwinds), and a refused release leaks `LEAF_BYTES`.
    unsafe {
        registry::register_mapping(
            mapping,
            len,
            || DefaultBackend::allocate(LEAF_BYTES),
            |leaf| {
                let _released = DefaultBackend::deallocate(leaf, LEAF_BYTES);
            },
        )
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use mnemosyne_core::constants::SEGMENT_SIZE;

    /// Base of a 16 GiB registry-leaf span far above the mappings a host hands
    /// out, so no other mapping has installed its leaf.
    const FABRICATED: usize = (1 << 45) + 7 * (1 << 34);
    /// Disjoint 16 GiB leaf span used for refused-release testing.
    const FABRICATED_REFUSED: usize = (1 << 45) + 8 * (1 << 34);

    static ALLOCATE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static ROLLBACK_DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
    static REFUSE_RELEASE: AtomicBool = AtomicBool::new(true);

    /// Hands out the fabricated mapping address, counting calls.
    struct FabricatedBackend;

    // SAFETY: test-only stub returning non-dereferenced addresses to exercise
    // mapping registry accounting, overflow checks, and refused releases.
    unsafe impl MemoryBackend for FabricatedBackend {
        unsafe fn allocate(_size: usize) -> *mut u8 {
            ALLOCATE_CALLS.fetch_add(1, Ordering::Relaxed);
            core::ptr::without_provenance_mut(FABRICATED)
        }

        unsafe fn deallocate(_ptr: *mut u8, _size: usize) -> bool {
            true
        }
    }

    struct OverflowBackend;

    // SAFETY: test-only stub returning non-dereferenced addresses to exercise
    // mapping registry accounting, overflow checks, and refused releases.
    unsafe impl MemoryBackend for OverflowBackend {
        unsafe fn allocate(size: usize) -> *mut u8 {
            core::ptr::without_provenance_mut(usize::MAX - size + 1)
        }

        unsafe fn deallocate(_ptr: *mut u8, _size: usize) -> bool {
            ROLLBACK_DEALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
            true
        }
    }

    struct RefusingFabricatedBackend;

    // SAFETY: test-only stub returning non-dereferenced addresses to exercise
    // mapping registry accounting, overflow checks, and refused releases.
    unsafe impl MemoryBackend for RefusingFabricatedBackend {
        unsafe fn allocate(_size: usize) -> *mut u8 {
            core::ptr::without_provenance_mut(FABRICATED_REFUSED)
        }

        unsafe fn deallocate(_ptr: *mut u8, _size: usize) -> bool {
            !REFUSE_RELEASE.swap(false, Ordering::Relaxed)
        }
    }

    #[test]
    fn registry_leaves_never_come_from_the_mapping_backend() {
        // SAFETY: nothing dereferences the fabricated mapping; `unmap` releases it.
        let mapping = unsafe { map::<FabricatedBackend>(SEGMENT_SIZE) };
        assert_eq!(mapping.addr(), FABRICATED);
        assert_eq!(ALLOCATE_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(registry::mapping_donor(FABRICATED + 1).addr(), FABRICATED);
        // SAFETY: `mapping` came from `map` with this length; no frees follow.
        assert!(unsafe { unmap::<FabricatedBackend>(mapping, SEGMENT_SIZE) });
        assert!(registry::mapping_donor(FABRICATED + 1).is_null());
    }

    #[test]
    fn map_rolls_back_when_registration_fails() {
        // SAFETY: fabricated overflowing range triggers `BeyondAddressSpace` without dereference.
        let mapping = unsafe { map::<OverflowBackend>(SEGMENT_SIZE) };
        assert!(mapping.is_null());
        assert_eq!(ROLLBACK_DEALLOC_CALLS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn unmap_reregisters_when_backend_refuses_release() {
        REFUSE_RELEASE.store(true, Ordering::Relaxed);
        // SAFETY: fabricated span is never dereferenced and is unmapped on the second call.
        let mapping = unsafe { map::<RefusingFabricatedBackend>(SEGMENT_SIZE) };
        assert!(!mapping.is_null());
        assert!(!unsafe { unmap::<RefusingFabricatedBackend>(mapping, SEGMENT_SIZE) });
        assert_eq!(
            registry::mapping_donor(FABRICATED_REFUSED + 1).addr(),
            FABRICATED_REFUSED
        );
        assert!(unsafe { unmap::<RefusingFabricatedBackend>(mapping, SEGMENT_SIZE) });
        assert!(registry::mapping_donor(FABRICATED_REFUSED + 1).is_null());
    }
}
