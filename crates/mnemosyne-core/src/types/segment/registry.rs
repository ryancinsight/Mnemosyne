//! Chunk registry: provenance source for free-path metadata (ADR 0012).
//!
//! Maps every 2 MiB chunk whose base lies inside a live backend mapping to
//! that mapping's pointer so [`locate_segment`](super::locate_segment) can
//! rebuild metadata pointers with `with_addr` instead of caller provenance
//! (ADR 0009 forbids exposed provenance). Wired in the follow-up ADR 0012 slice.
//!
//! # Geometry
//!
//! Static root indexed by high chunk bits; leaves hold `2^LEAF_BITS` donor
//! slots allocated on first use and never freed. [`VA_BITS`] bounds the
//! target's unhinted user address space; out-of-range mappings are refused.
//!
//! # Atomics
//!
//! Uses `core` atomics directly (`static` root cannot use
//! [`loom_shim`](crate::loom_shim)). A leaf is zeroed before its `Release` CAS
//! installs it; readers load root slots with `Acquire` to observe the zeroing.
//! Donor accesses are `Relaxed` because allocation hand-off orders a free after
//! its block's registration.

use crate::constants::SEGMENT_SIZE;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

/// User virtual-address bits this target hands out without an mmap hint.
///
/// x86-64: 47 on Windows 8.1+ and on Linux unless mmap is hinted above 2^47
/// (Linux `arch/x86/x86_64/5level-paging`, §30.3.2). AArch64 Linux: 48 unless
/// mmap is hinted above 2^48 (`arch/arm64/memory`, "52-bit userspace VAs").
/// 32-bit targets: the whole pointer.
#[cfg(target_pointer_width = "32")]
pub const VA_BITS: u32 = 32;
/// User virtual-address bits this target hands out without an mmap hint.
#[cfg(all(target_pointer_width = "64", target_arch = "x86_64"))]
pub const VA_BITS: u32 = 47;
/// User virtual-address bits this target hands out without an mmap hint.
#[cfg(all(target_pointer_width = "64", not(target_arch = "x86_64")))]
pub const VA_BITS: u32 = 48;

const CHUNK_SHIFT: u32 = SEGMENT_SIZE.trailing_zeros();
const CHUNK_BITS: u32 = VA_BITS - CHUNK_SHIFT;
const LEAF_BITS: u32 = if CHUNK_BITS < 13 { CHUNK_BITS } else { 13 };
const ROOT_BITS: u32 = CHUNK_BITS - LEAF_BITS;
const LEAF_LEN: usize = 1 << LEAF_BITS;
const ROOT_LEN: usize = 1 << ROOT_BITS;

/// Bytes of one registry leaf; the size every `allocate_leaf` call must supply.
pub const LEAF_BYTES: usize = LEAF_LEN * size_of::<AtomicPtr<u8>>();

/// One level-2 table: a donor pointer per chunk, null when unregistered.
#[repr(transparent)]
struct Leaf {
    donors: [AtomicPtr<u8>; LEAF_LEN],
}

#[repr(align(64))]
struct RootTable([AtomicPtr<Leaf>; ROOT_LEN]);

const _: () = assert!(
    VA_BITS > CHUNK_SHIFT
        && ROOT_BITS + LEAF_BITS == CHUNK_BITS
        && size_of::<Leaf>() == LEAF_BYTES
        && align_of::<Leaf>() == align_of::<AtomicPtr<u8>>()
);

static ROOT: RootTable = RootTable([const { AtomicPtr::new(core::ptr::null_mut()) }; ROOT_LEN]);

/// Number of leaves installed in [`ROOT`]; leaves are never freed.
static INSTALLED_LEAVES: AtomicUsize = AtomicUsize::new(0);

/// Bytes of registry leaves installed so far.
///
/// Leaves come from the registering caller's leaf provider and live for the
/// rest of the process, so this only grows; it is the registry's share of that
/// provider's mapped bytes.
#[must_use]
pub fn installed_leaf_bytes() -> usize {
    INSTALLED_LEAVES.load(Ordering::Relaxed) * LEAF_BYTES
}

/// Why a mapping could not be registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegistrationError {
    /// The mapping ends above `2^VA_BITS`, so its chunks have no root slot.
    BeyondAddressSpace,
    /// `allocate_leaf` returned null.
    LeafUnavailable,
    /// No chunk base lies inside the mapping. Every metadata lookup starts from
    /// the base of the chunk holding the block, so the free path could resolve
    /// no block of such a mapping.
    NoChunkBase,
}

/// Chunk indices whose base address lies in `[start, start + len)`, or `None` on overflow.
fn chunk_range(start: usize, len: usize) -> Option<core::ops::Range<usize>> {
    let first = start.div_ceil(SEGMENT_SIZE);
    let end = start.checked_add(len)?;
    let last_exclusive = end.div_ceil(SEGMENT_SIZE);
    Some(first..last_exclusive)
}

/// Registers every chunk whose base lies inside `mapping[..len]`.
///
/// # Errors
///
/// [`RegistrationError::BeyondAddressSpace`] when the mapping ends above
/// `2^VA_BITS`; [`RegistrationError::LeafUnavailable`] when a leaf is needed
/// and `allocate_leaf` returns null. Chunks registered before the failure are
/// unregistered again. [`RegistrationError::NoChunkBase`] when no chunk base
/// lies inside the mapping.
///
/// # Safety
///
/// `mapping` must be the start of a live backend mapping of `len` bytes whose
/// provenance covers the whole mapping, not yet registered; registration must
/// happen-before any free of a block in it. `allocate_leaf` and `release_leaf`
/// must not unwind; `allocate_leaf` must return null or a unique, writable,
/// `LEAF_BYTES`-long region aligned to `align_of::<AtomicPtr<u8>>()` that stays
/// live for `'static` unless passed to `release_leaf`. `release_leaf` receives
/// only regions `allocate_leaf` returned that the registry did not install.
pub unsafe fn register_mapping(
    mapping: *mut u8,
    len: usize,
    mut allocate_leaf: impl FnMut() -> *mut u8,
    mut release_leaf: impl FnMut(*mut u8),
) -> Result<(), RegistrationError> {
    let chunks = chunk_range(mapping.addr(), len).ok_or(RegistrationError::BeyondAddressSpace)?;
    if chunks.end > ROOT_LEN << LEAF_BITS {
        return Err(RegistrationError::BeyondAddressSpace);
    }
    if chunks.is_empty() {
        return Err(RegistrationError::NoChunkBase);
    }
    for chunk in chunks.clone() {
        let slot = &ROOT.0[chunk >> LEAF_BITS];
        // Acquire: pairs with the installing compare-exchange's Release, so the
        // leaf's zeroing happens-before the donor store below, even when another
        // registration installed it.
        let mut leaf = slot.load(Ordering::Acquire);
        if leaf.is_null() {
            let fresh = allocate_leaf().cast::<Leaf>();
            if fresh.is_null() {
                // SAFETY: the chunks before `chunk` were registered by this call
                // for this same unpublished mapping; no free can observe them.
                unsafe { unregister_mapping_chunks(chunks.start..chunk) };
                return Err(RegistrationError::LeafUnavailable);
            }
            // SAFETY: `allocate_leaf` returned `LEAF_BYTES` writable bytes; a
            // zeroed leaf is a leaf of null donors.
            unsafe { core::ptr::write_bytes(fresh.cast::<u8>(), 0, LEAF_BYTES) };
            // Success Release: publishes the zeroing to every later Acquire load
            // of the slot; the replaced null carries nothing to acquire. Failure
            // Acquire: pairs with the winner's Release, so its zeroing
            // happens-before this call's donor store into its leaf.
            leaf = match slot.compare_exchange(
                core::ptr::null_mut(),
                fresh,
                Ordering::Release,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    // Relaxed: a statistic; no access is ordered by it.
                    INSTALLED_LEAVES.fetch_add(1, Ordering::Relaxed);
                    fresh
                }
                Err(installed) => {
                    release_leaf(fresh.cast());
                    installed
                }
            };
        }
        // Relaxed: a free of a block in the mapping is ordered after this store
        // by the allocation hand-off (module docs, Atomics).
        // SAFETY: `leaf` is non-null, aligned, zero-initialized (via local
        // `write_bytes` or the `Acquire` load), never freed, and accessed only
        // atomically; the index is masked to `LEAF_LEN`.
        unsafe { (*leaf).donors[chunk & (LEAF_LEN - 1)].store(mapping, Ordering::Relaxed) };
    }
    Ok(())
}

/// Unregisters every chunk whose base lies inside `mapping[..len]`.
///
/// # Safety
///
/// `mapping`/`len` must describe a mapping [`register_mapping`] registered, no
/// concurrent registration/unregistration may overlap its chunks, no free of a
/// block inside it may run concurrently or afterwards, and unregistration must
/// happen-before any later re-registration of the same chunk addresses.
pub unsafe fn unregister_mapping(mapping: *mut u8, len: usize) {
    let Some(chunks) = chunk_range(mapping.addr(), len) else {
        debug_assert!(false, "invariant: registered mapping cannot overflow usize");
        return;
    };
    // SAFETY: the caller guarantees `mapping`/`len` were registered and that no
    // overlapping mutation or free follows.
    unsafe { unregister_mapping_chunks(chunks) };
}

/// Clears the donor of every chunk in `chunks`.
///
/// # Safety
///
/// Every chunk in `chunks` must be registered, and no free of a block inside
/// those chunks may run concurrently or afterwards.
unsafe fn unregister_mapping_chunks(chunks: core::ops::Range<usize>) {
    for chunk in chunks {
        // Acquire: pairs with the installing compare-exchange's Release, so the
        // leaf's zeroing happens-before the donor store below.
        let leaf = ROOT.0[chunk >> LEAF_BITS].load(Ordering::Acquire);
        debug_assert!(!leaf.is_null(), "invariant: a registered chunk has a leaf");
        // SAFETY: a non-null root entry is an aligned, zero-initialized
        // installed leaf (via `Acquire` above), never freed.
        if let Some(leaf) = unsafe { leaf.as_ref() } {
            // Relaxed: the caller guarantees no free in these chunks follows, so
            // no load needs to be ordered after the cleared donor.
            leaf.donors[chunk & (LEAF_LEN - 1)].store(core::ptr::null_mut(), Ordering::Relaxed);
        }
    }
}

/// The mapping pointer registered for the chunk containing `addr`, or null.
///
/// When non-null and while that mapping stays live and registered for the chunk
/// holding `addr`, the returned pointer carries the mapping's whole provenance,
/// so `donor.with_addr(a)` is valid for any `a` inside it.
#[inline(always)]
#[must_use]
pub fn mapping_donor(addr: usize) -> *mut u8 {
    let chunk = addr >> CHUNK_SHIFT;
    let Some(slot) = ROOT.0.get(chunk >> LEAF_BITS) else {
        return core::ptr::null_mut();
    };
    // Acquire: pairs with the installing compare-exchange's Release, so the
    // leaf's zeroing happens-before the donor load below even when no other
    // edge orders this lookup after the installation.
    let leaf = slot.load(Ordering::Acquire);
    // SAFETY: a non-null root entry is an installed leaf, never freed.
    match unsafe { leaf.as_ref() } {
        // Relaxed: the allocation hand-off orders a free after its block's
        // registration (module docs, Atomics).
        Some(leaf) => leaf.donors[chunk & (LEAF_LEN - 1)].load(Ordering::Relaxed),
        None => core::ptr::null_mut(),
    }
}

#[cfg(test)]
mod tests;
