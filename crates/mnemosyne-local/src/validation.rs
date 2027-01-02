use mnemosyne_core::policy::AllocPolicy;

/// Non-generic SSOT for byte-initialization at allocation time.
///
/// Called `P::ZERO_INITIALIZE`/`P::ENABLE_POISONING`/`P::POISON_ALLOC_BYTE` booleans are
/// const-propagated at every call site, so all branches that don't apply are
/// dead-code-eliminated with zero runtime cost.
///
/// # Safety
///
/// `ptr` must be valid for writes of `size` bytes.
#[inline(always)]
pub(crate) unsafe fn init_bytes(
    ptr: *mut u8,
    size: usize,
    zero_init: bool,
    poison: bool,
    poison_byte: u8,
) {
    if zero_init {
        // SAFETY: `ptr` valid for `size` bytes per contract.
        unsafe { core::ptr::write_bytes(ptr, 0, size) };
    } else if poison {
        // SAFETY: `ptr` valid for `size` bytes per contract.
        unsafe { core::ptr::write_bytes(ptr, poison_byte, size) };
    }
}

/// Non-generic SSOT for byte-poisoning at deallocation time.
///
/// # Safety
///
/// `ptr` must be valid for writes of `size` bytes until the surrounding free
/// operation completes.
#[inline(always)]
pub(crate) unsafe fn poison_bytes(ptr: *mut u8, size: usize, poison: bool, poison_byte: u8) {
    if poison {
        // SAFETY: `ptr` valid for `size` bytes per contract.
        unsafe { core::ptr::write_bytes(ptr, poison_byte, size) };
    }
}

/// Applies allocation-time initialization required by `P`.
///
/// # Safety
///
/// `ptr` must be valid for writes of `size` bytes and must refer to memory
/// owned by the current allocation operation.
#[inline(always)]
pub unsafe fn initialize_allocated_bytes<P: AllocPolicy>(ptr: *mut u8, size: usize) {
    // SAFETY: forwarded — same contract.
    unsafe {
        init_bytes(
            ptr,
            size,
            P::ZERO_INITIALIZE,
            P::ENABLE_POISONING,
            P::POISON_ALLOC_BYTE,
        )
    }
}

/// Applies free-time poisoning required by `P`.
///
/// # Safety
///
/// `ptr` must be valid for writes of `size` bytes until the surrounding free
/// operation completes.
#[inline(always)]
pub unsafe fn poison_freed_bytes<P: AllocPolicy>(ptr: *mut u8, size: usize) {
    // SAFETY: forwarded — same contract.
    unsafe { poison_bytes(ptr, size, P::ENABLE_POISONING, P::POISON_FREE_BYTE) }
}

/// Allocates a large/huge block and initializes it per policy, skipping
/// redundant zeroing on fresh OS mappings when `B::FRESH_MAPPINGS_ZEROED` is
/// `true` and never poisoning zero-initialized allocations (`#490`).
///
/// Extracted so the non-`P` body compiles once per `B`; callers pass the
/// policy flags as plain booleans which the compiler constant-folds.
///
/// # Safety
///
/// `size != 0` and `align` is a non-zero power of two.
#[inline(always)]
pub unsafe fn allocate_large_or_huge_initialized<B: mnemosyne_arena::HasSegmentPool>(
    size: usize,
    align: usize,
    enable_poisoning: bool,
    zero_init: bool,
    poison_alloc_byte: u8,
) -> *mut u8 {
    // SAFETY: `size != 0` and `align` is valid per the caller's contract.
    let (ptr, is_fresh_os_mapping) = unsafe {
        mnemosyne_arena::allocate_large_or_huge_with_freshness::<B>(size, align, enable_poisoning)
    };
    if !ptr.is_null() {
        let needs_zero = zero_init && !(is_fresh_os_mapping && B::FRESH_MAPPINGS_ZEROED);
        let needs_poison = !zero_init && enable_poisoning;
        // SAFETY: `ptr` is a freshly allocated block; `size` bytes of writes
        // stay within the allocation.
        unsafe { init_bytes(ptr, size, needs_zero, needs_poison, poison_alloc_byte) };
    }
    ptr
}
