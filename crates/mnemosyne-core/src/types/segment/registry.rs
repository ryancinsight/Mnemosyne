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
//! Registration stores `ends[idx]` (`Relaxed`) before `donors[idx]` (`Release`),
//! and unregistration clears `donors[idx]` (`Release`) before `ends[idx]`
//! (`Relaxed`), so [`mapping_donor_checked`] (and [`is_registered_addr`]) loads
//! `donors[idx]` (`Acquire`) then `ends[idx]` (`Relaxed`) to observe exact
//! `[mapping, mapping + len)` bounds.
//! [`mapping_donor`] keeps its `Relaxed` load because allocation hand-off
//! orders a free after its block's registration.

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
pub const LEAF_BYTES: usize = size_of::<Leaf>();

/// One level-2 table (SoA): a donor pointer per chunk plus its exclusive end
/// address so hot-path [`mapping_donor`] keeps 8 donors per 64-byte cache line.
#[repr(C)]
struct Leaf {
    donors: [AtomicPtr<u8>; LEAF_LEN],
    ends: [AtomicUsize; LEAF_LEN],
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

/// The installed leaf for `chunk`, or null when its root slot is empty or out
/// of range.
///
/// Lookups index `ROOT.0[i]` and project `(*leaf).donors[idx]` as places, so
/// each call borrows one atomic. Forming `&[_; ROOT_LEN]` (as `<[_]>::get`
/// does) or `&Leaf` would make Miri retag all 8 K root slots or 16 K leaf
/// atomics on every free, about 100 ms each under Stacked Borrows; native
/// code is identical either way.
#[inline(always)]
fn leaf_for(chunk: usize) -> *mut Leaf {
    let root_index = chunk >> LEAF_BITS;
    if root_index >= ROOT_LEN {
        return core::ptr::null_mut();
    }
    // Acquire: pairs with the installing compare-exchange's Release, so the
    // leaf's zeroing happens-before any donor or end load through it, even
    // when no other edge orders this lookup after the installation.
    ROOT.0[root_index].load(Ordering::Acquire)
}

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
    let end = mapping
        .addr()
        .checked_add(len)
        .ok_or(RegistrationError::BeyondAddressSpace)?;
    let chunks = chunk_range(mapping.addr(), len).ok_or(RegistrationError::BeyondAddressSpace)?;
    if chunks.end > ROOT_LEN << LEAF_BITS {
        return Err(RegistrationError::BeyondAddressSpace);
    }
    if chunks.is_empty() {
        return Err(RegistrationError::NoChunkBase);
    }
    let first_chunk = chunks.start;
    let mut cached_root_index = usize::MAX;
    let mut cached_leaf: *mut Leaf = core::ptr::null_mut();
    for chunk in chunks {
        let root_index = chunk >> LEAF_BITS;
        let leaf = if root_index == cached_root_index {
            cached_leaf
        } else {
            let slot = &ROOT.0[root_index];
            // Acquire: pairs with the installing compare-exchange's Release, so the
            // leaf's zeroing happens-before the donor store below, even when another
            // registration installed it.
            let mut leaf = slot.load(Ordering::Acquire);
            if leaf.is_null() {
                let fresh = allocate_leaf().cast::<Leaf>();
                if fresh.is_null() {
                    // SAFETY: the chunks before `chunk` were registered by this call
                    // for this same unpublished mapping; no free can observe them.
                    unsafe { unregister_mapping_chunks(first_chunk..chunk) };
                    return Err(RegistrationError::LeafUnavailable);
                }
                // SAFETY: `allocate_leaf` returned `LEAF_BYTES` writable bytes; a
                // zeroed leaf is a leaf of null donors and zero ends.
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
            cached_root_index = root_index;
            cached_leaf = leaf;
            leaf
        };
        let idx = chunk & (LEAF_LEN - 1);
        // SAFETY: `leaf` is non-null, aligned, zero-initialized (via local
        // `write_bytes` or the `Acquire` load), never freed, and accessed only
        // atomically; `idx` is masked to `LEAF_LEN`. Storing `ends` (`Relaxed`)
        // before `donors` (`Release`) publishes exact bounds to
        // `is_registered_addr`.
        unsafe {
            (*leaf).ends[idx].store(end, Ordering::Relaxed);
            (*leaf).donors[idx].store(mapping, Ordering::Release);
        }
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

/// Clears the donor and end bound of every chunk in `chunks`.
///
/// # Safety
///
/// Every chunk in `chunks` must be registered, and no free of a block inside
/// those chunks may run concurrently or afterwards.
unsafe fn unregister_mapping_chunks(chunks: core::ops::Range<usize>) {
    let mut cached_root_index = usize::MAX;
    let mut cached_leaf: *mut Leaf = core::ptr::null_mut();
    for chunk in chunks {
        let root_index = chunk >> LEAF_BITS;
        let leaf = if root_index == cached_root_index {
            cached_leaf
        } else {
            let loaded = leaf_for(chunk);
            cached_root_index = root_index;
            cached_leaf = loaded;
            loaded
        };
        debug_assert!(!leaf.is_null(), "invariant: a registered chunk has a leaf");
        if leaf.is_null() {
            continue;
        }
        let idx = chunk & (LEAF_LEN - 1);
        // SAFETY: a non-null root entry is an aligned, zero-initialized
        // installed leaf (`leaf_for`'s Acquire), never freed; `idx` is masked
        // to `LEAF_LEN`. Clear `donors` (`Release`) before `ends` (`Relaxed`)
        // so `is_registered_addr` observes either null or zero (fail-closed).
        unsafe {
            (*leaf).donors[idx].store(core::ptr::null_mut(), Ordering::Release);
            (*leaf).ends[idx].store(0, Ordering::Relaxed);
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
    let leaf = leaf_for(chunk);
    if leaf.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: a non-null root entry is an installed leaf, never freed; the
    // index is masked to `LEAF_LEN`. Relaxed: the allocation hand-off orders a
    // free after its block's registration (module docs, Atomics).
    unsafe { (*leaf).donors[chunk & (LEAF_LEN - 1)].load(Ordering::Relaxed) }
}

/// The mapping pointer registered for the chunk containing `addr` when `addr`
/// falls inside `[mapping, mapping + len)`, or null otherwise.
///
/// Loads `donors[idx]` with `Acquire` ordering (pairing with
/// [`register_mapping`]'s `Release` store) and `ends[idx]` with `Relaxed`,
/// rejecting trailing slack past `mapping + len` inside the last chunk.
#[inline]
#[must_use]
pub fn mapping_donor_checked(addr: usize) -> *mut u8 {
    let chunk = addr >> CHUNK_SHIFT;
    let leaf = leaf_for(chunk);
    if leaf.is_null() {
        return core::ptr::null_mut();
    }
    let idx = chunk & (LEAF_LEN - 1);
    // SAFETY: a non-null root entry is an installed leaf, never freed; `idx` is
    // masked to `LEAF_LEN`. Acquire on `donors[idx]` pairs with
    // `register_mapping`'s Release store, so `ends[idx]` reflects at least that
    // registration's bound.
    let (donor, end) = unsafe {
        let donor = (*leaf).donors[idx].load(Ordering::Acquire);
        if donor.is_null() {
            return core::ptr::null_mut();
        }
        (donor, (*leaf).ends[idx].load(Ordering::Relaxed))
    };
    if addr >= donor.addr() && addr < end {
        donor
    } else {
        core::ptr::null_mut()
    }
}

/// Returns `true` when `addr` falls inside `[mapping, mapping + len)` of a
/// live registered mapping in the chunk holding `addr`.
#[inline]
#[must_use]
pub fn is_registered_addr(addr: usize) -> bool {
    !mapping_donor_checked(addr).is_null()
}

#[cfg(test)]
mod tests;
