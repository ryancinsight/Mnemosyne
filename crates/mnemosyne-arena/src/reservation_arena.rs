//! Contiguous multi-segment virtual reservation arenas.
//!
//! Each arena reserves `(slots + 1) * SEGMENT_SIZE` bytes in a single backend
//! mapping, aligns the base up to `SEGMENT_ALIGN`, decommits unused head/tail
//! slack, and hands out `SEGMENT_ALIGN`-aligned 2 MiB segment slots via a
//! lock-free 64-bit bitmap.
//!
//! [`ReservationArena`] exposes an explicit standalone arena handle for callers
//! that want isolated segment reservations, while `GlobalReservationArena`
//! provides the process-global per-backend chunk table embedded in
//! [`crate::segment::pool::BackendPools`].

use crate::segment::HasSegmentPool;
use crate::segment::alloc::decommit_mapping_slack;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use mnemosyne_core::align::checked_align_up;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, SEGMENT_ALIGN, SEGMENT_SIZE};
use mnemosyne_core::options::effective_minimal_purge_size;
use mnemosyne_core::types::Segment;
use themis::NumaNodeId;

/// Maximum number of 2 MiB segment slots representable in one arena bitmap.
pub const MAX_RESERVATION_SLOTS: usize = 64;

/// Default number of segment slots per global reservation chunk.
///
/// Uses smaller chunks under Miri and 32-bit targets to bound virtual address
/// space pressure while using 64 MiB usable chunks (32 slots) on 64-bit hosts.
pub const DEFAULT_RESERVATION_SLOTS: usize = if cfg!(any(miri, target_pointer_width = "32")) {
    4
} else {
    32
};

/// Maximum number of concurrently active chunks in [`GlobalReservationArena`].
const MAX_GLOBAL_CHUNKS: usize = 32;

const STATE_MASK: usize = 0b11;
const STATE_EMPTY: usize = 0;
const STATE_INIT: usize = 1;
const STATE_ACTIVE: usize = 2;
const STATE_RECLAIMING: usize = 3;
const PIN_UNIT: usize = 1 << 2;

const _: () = assert!(MAX_GLOBAL_CHUNKS < u16::MAX as usize);
const _: () = assert!(DEFAULT_RESERVATION_SLOTS >= 1);
const _: () = assert!(DEFAULT_RESERVATION_SLOTS <= MAX_RESERVATION_SLOTS);

#[inline(always)]
const fn slot_mask(slots: usize) -> u64 {
    if slots >= MAX_RESERVATION_SLOTS {
        u64::MAX
    } else {
        (1_u64 << slots) - 1
    }
}

/// Resets or decommits `[slot_ptr + ALLOC_PAGE_BYTES, slot_ptr + SEGMENT_SIZE)`,
/// leaving Page 0 intact so header metadata remains readable.
///
/// Returns `(applied, zeroed)` mirroring `reset_pool_segment`.
///
/// # Safety
///
/// `slot_ptr` must be an exclusively owned, live, initialized segment slot
/// backed by `B`.
#[inline]
unsafe fn reset_slot_user_pages<B: HasSegmentPool>(slot_ptr: *mut Segment) -> (bool, bool) {
    // SAFETY: caller exclusively owns the full `SEGMENT_SIZE` slot.
    let reset_ptr = unsafe { slot_ptr.cast::<u8>().add(ALLOC_PAGE_BYTES) };
    let reset_size = SEGMENT_SIZE - ALLOC_PAGE_BYTES;
    let effective_min = effective_minimal_purge_size();

    if B::SUPPORTS_ZEROING_RESET && reset_size >= effective_min {
        // SAFETY: exclusive unused user-page range inside the slot.
        (unsafe { B::page_zero_reset(reset_ptr, reset_size) }, true)
    } else if B::SUPPORTS_DECOMMIT && B::DECOMMIT_ZEROES_ON_RECOMMIT {
        // SAFETY: exclusive unused user-page range; zero bit awaits recommit.
        (unsafe { B::decommit(reset_ptr, reset_size) }, false)
    } else if B::SUPPORTS_PAGE_RESET {
        // SAFETY: exclusive unused user-page range; non-zeroing reset.
        (unsafe { B::page_reset(reset_ptr, reset_size) }, false)
    } else {
        (false, false)
    }
}

/// Atomically claims one set bit in `bitmap`, returning its index if any.
#[inline]
fn claim_free_bit(bitmap: &AtomicU64) -> Option<usize> {
    let mut current = bitmap.load(Ordering::Acquire);
    while current != 0 {
        let idx = current.trailing_zeros() as usize;
        let next = current & !(1_u64 << idx);
        match bitmap.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(idx),
            Err(actual) => current = actual,
        }
    }
    None
}

/// Atomically claims one bit that is set in `free_bitmap` and clear in
/// `reset_bitmap`, returning its index if any.
#[inline]
fn claim_unreset_free_bit(free_bitmap: &AtomicU64, reset_bitmap: &AtomicU64) -> Option<usize> {
    let mut current = free_bitmap.load(Ordering::Acquire);
    loop {
        let candidates = current & !reset_bitmap.load(Ordering::Acquire);
        if candidates == 0 {
            return None;
        }
        let idx = candidates.trailing_zeros() as usize;
        let bit = 1_u64 << idx;
        let next = current & !bit;
        match free_bitmap.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {
                if (reset_bitmap.load(Ordering::Acquire) & bit) != 0 {
                    free_bitmap.fetch_or(bit, Ordering::Release);
                    current = free_bitmap.load(Ordering::Acquire);
                    continue;
                }
                return Some(idx);
            }
            Err(actual) => current = actual,
        }
    }
}

/// Maps a contiguous reservation chunk, aligns its base to `SEGMENT_ALIGN`, and
/// decommits head/tail alignment slack.
fn map_chunk<B: HasSegmentPool>(slots: usize) -> Option<(*mut u8, usize, usize)> {
    if slots == 0 || slots > MAX_RESERVATION_SLOTS {
        return None;
    }
    let usable_bytes = slots.checked_mul(SEGMENT_SIZE)?;
    let raw_size = usable_bytes.checked_add(SEGMENT_SIZE)?;
    // SAFETY: `raw_size` is non-zero and `SEGMENT_SIZE`-aligned.
    let raw_ptr = unsafe { crate::mapping::map::<B>(raw_size) };
    if raw_ptr.is_null() {
        return None;
    }
    let Some(aligned_base) = checked_align_up(raw_ptr.addr(), SEGMENT_ALIGN) else {
        // SAFETY: releasing the mapping just returned by `map`.
        let _ = unsafe { crate::mapping::unmap::<B>(raw_ptr, raw_size) };
        return None;
    };
    let Some(tail_slack_start) = aligned_base.checked_add(usable_bytes) else {
        // SAFETY: releasing the mapping just returned by `map`.
        let _ = unsafe { crate::mapping::unmap::<B>(raw_ptr, raw_size) };
        return None;
    };
    let Some(mapping_end) = raw_ptr.addr().checked_add(raw_size) else {
        // SAFETY: releasing the mapping just returned by `map`.
        let _ = unsafe { crate::mapping::unmap::<B>(raw_ptr, raw_size) };
        return None;
    };
    // SAFETY: `[raw_ptr, aligned_base)` and `[tail_slack_start, mapping_end)`
    // are page-aligned, data-free slack subranges of the live mapping.
    let _ = unsafe {
        decommit_mapping_slack::<B>(raw_ptr, aligned_base, tail_slack_start, mapping_end)
    };
    Some((raw_ptr, raw_size, aligned_base))
}

/// Initializes a claimed slot pointer derived from `raw_ptr` provenance.
///
/// # Safety
///
/// `raw_ptr` must own a live chunk covering `[aligned_base + idx * SEGMENT_SIZE,
/// aligned_base + (idx + 1) * SEGMENT_SIZE)`, exclusively owned by the caller.
#[inline]
unsafe fn init_claimed_slot(
    raw_ptr: *mut u8,
    aligned_base: usize,
    idx: usize,
    numa_node: NumaNodeId,
    chunk_slot: u16,
    was_reset: bool,
    was_zeroed: bool,
) -> *mut Segment {
    let slot_addr = aligned_base + idx * SEGMENT_SIZE;
    let slot_raw = raw_ptr.map_addr(|_| slot_addr);
    let seg = slot_raw.cast::<Segment>();
    // SAFETY: `seg` is an exclusively owned `SEGMENT_ALIGN`-aligned slot.
    unsafe {
        Segment::initialize(seg, slot_raw, numa_node);
        Segment::set_arena_chunk_slot(seg, chunk_slot);
        (*seg).page_reset_mask = if was_reset { !1_u32 } else { 0 };
        (*seg).page_zeroed_mask = if was_zeroed { !1_u32 } else { 0 };
    }
    seg
}

/// Standalone contiguous multi-segment virtual reservation arena.
///
/// Reserves up to [`MAX_RESERVATION_SLOTS`] aligned 2 MiB segment slots in one
/// backend mapping and manages slot ownership with lock-free atomic bitmaps.
pub struct ReservationArena<B: HasSegmentPool> {
    raw_ptr: *mut u8,
    raw_size: usize,
    aligned_base: usize,
    slots: usize,
    free_bitmap: AtomicU64,
    reset_bitmap: AtomicU64,
    zeroed_bitmap: AtomicU64,
    _backend: PhantomData<fn() -> B>,
}

// SAFETY: `ReservationArena` owns an exclusive backend mapping and coordinates
// all slot mutations through atomic bitmaps.
unsafe impl<B: HasSegmentPool> Send for ReservationArena<B> {}
// SAFETY: all methods operate atomically on disjoint segment slots.
unsafe impl<B: HasSegmentPool> Sync for ReservationArena<B> {}

impl<B: HasSegmentPool> ReservationArena<B> {
    /// Reserves a new contiguous arena holding `slots` aligned segments.
    ///
    /// Returns `None` when `slots == 0`, `slots > MAX_RESERVATION_SLOTS`, size
    /// arithmetic overflows, or the backend mapping fails.
    #[must_use]
    pub fn try_new(slots: usize) -> Option<Self> {
        let (raw_ptr, raw_size, aligned_base) = map_chunk::<B>(slots)?;
        let mask = slot_mask(slots);
        let zeroed = if B::FRESH_MAPPINGS_ZEROED { mask } else { 0 };
        Some(Self {
            raw_ptr,
            raw_size,
            aligned_base,
            slots,
            free_bitmap: AtomicU64::new(mask),
            reset_bitmap: AtomicU64::new(0),
            zeroed_bitmap: AtomicU64::new(zeroed),
            _backend: PhantomData,
        })
    }

    /// Acquires and initializes one free segment slot from this arena.
    #[inline]
    pub fn try_acquire_segment(&self, numa_node: NumaNodeId) -> Option<*mut Segment> {
        let idx = claim_free_bit(&self.free_bitmap)?;
        let bit = 1_u64 << idx;
        let was_reset = (self.reset_bitmap.fetch_and(!bit, Ordering::AcqRel) & bit) != 0;
        let was_zeroed = (self.zeroed_bitmap.fetch_and(!bit, Ordering::AcqRel) & bit) != 0;
        // SAFETY: claiming `bit` grants exclusive ownership of slot `idx`.
        Some(unsafe {
            init_claimed_slot(
                self.raw_ptr,
                self.aligned_base,
                idx,
                numa_node,
                0,
                was_reset,
                was_zeroed,
            )
        })
    }

    /// Returns a segment previously acquired from this arena.
    ///
    /// When `reset_backing` is `true`, user pages `1..PAGES_PER_SEGMENT` are
    /// reset/decommitted before the slot becomes acquirable again. Returns
    /// `false` if `segment` does not belong to this arena.
    ///
    /// # Safety
    ///
    /// `segment` must be exclusively owned by the caller with no live user
    /// allocations or concurrent references.
    pub unsafe fn release_segment(&self, segment: *mut Segment, reset_backing: bool) -> bool {
        let Some(idx) = self.slot_index_of(segment) else {
            return false;
        };
        let bit = 1_u64 << idx;
        let (is_reset, is_zeroed) = if reset_backing
            // SAFETY: caller exclusively owns `segment`.
            && unsafe { (*segment).page_reset_mask } != !1_u32
        {
            // SAFETY: caller exclusively owns `segment`.
            let (applied, zeroed) = unsafe { reset_slot_user_pages::<B>(segment) };
            (applied, applied && zeroed)
        } else {
            // SAFETY: caller exclusively owns `segment`.
            unsafe {
                let r = (*segment).page_reset_mask == !1_u32;
                let z = (*segment).page_zeroed_mask == !1_u32;
                (r, z)
            }
        };
        if is_reset {
            self.reset_bitmap.fetch_or(bit, Ordering::Release);
        } else {
            self.reset_bitmap.fetch_and(!bit, Ordering::Release);
        }
        if is_zeroed {
            self.zeroed_bitmap.fetch_or(bit, Ordering::Release);
        } else {
            self.zeroed_bitmap.fetch_and(!bit, Ordering::Release);
        }
        // Release publishes the reset/zeroed state to the next acquirer.
        self.free_bitmap.fetch_or(bit, Ordering::Release);
        true
    }

    /// Resets physical backing for every free slot not already marked reset,
    /// returning the number of slots reset.
    ///
    /// # Safety
    ///
    /// Caller must ensure no live references exist into free arena slots.
    pub unsafe fn purge_free_segments(&self) -> usize {
        let mut reset_count = 0usize;
        while let Some(idx) = claim_unreset_free_bit(&self.free_bitmap, &self.reset_bitmap) {
            let bit = 1_u64 << idx;
            let slot_ptr = self
                .raw_ptr
                .map_addr(|_| self.aligned_base + idx * SEGMENT_SIZE)
                .cast::<Segment>();
            // SAFETY: claiming `bit` gives exclusive access to this free slot.
            let (applied, zeroed) = unsafe { reset_slot_user_pages::<B>(slot_ptr) };
            if applied {
                reset_count += 1;
                self.reset_bitmap.fetch_or(bit, Ordering::Release);
                if zeroed {
                    self.zeroed_bitmap.fetch_or(bit, Ordering::Release);
                } else {
                    self.zeroed_bitmap.fetch_and(!bit, Ordering::Release);
                }
            }
            self.free_bitmap.fetch_or(bit, Ordering::Release);
        }
        reset_count
    }

    /// Total number of segment slots in this arena.
    #[inline(always)]
    #[must_use]
    pub fn slot_count(&self) -> usize {
        self.slots
    }

    /// Snapshot of currently free segment slots.
    #[inline(always)]
    #[must_use]
    pub fn free_count(&self) -> usize {
        self.free_bitmap.load(Ordering::Relaxed).count_ones() as usize
    }

    /// Snapshot of currently acquired segment slots.
    #[inline(always)]
    #[must_use]
    pub fn in_use_count(&self) -> usize {
        self.slots.saturating_sub(self.free_count())
    }

    /// Snapshot of slots currently marked as having reset backing.
    #[inline(always)]
    #[must_use]
    pub fn reset_count(&self) -> usize {
        self.reset_bitmap.load(Ordering::Relaxed).count_ones() as usize
    }

    /// Total virtual bytes reserved by the underlying backend mapping.
    #[inline(always)]
    #[must_use]
    pub fn reserved_bytes(&self) -> usize {
        self.raw_size
    }

    /// `SEGMENT_ALIGN`-aligned base address of slot 0.
    #[inline(always)]
    #[must_use]
    pub fn aligned_base(&self) -> usize {
        self.aligned_base
    }

    #[inline]
    fn slot_index_of(&self, segment: *mut Segment) -> Option<usize> {
        let addr = segment.addr();
        let offset = addr.checked_sub(self.aligned_base)?;
        if !offset.is_multiple_of(SEGMENT_SIZE) {
            return None;
        }
        let idx = offset / SEGMENT_SIZE;
        (idx < self.slots).then_some(idx)
    }
}

impl<B: HasSegmentPool> Drop for ReservationArena<B> {
    fn drop(&mut self) {
        if !self.raw_ptr.is_null() && self.raw_size > 0 {
            // SAFETY: `self` owns the original `(raw_ptr, raw_size)` mapping.
            let _ = unsafe { crate::mapping::unmap::<B>(self.raw_ptr, self.raw_size) };
        }
    }
}

struct ReservationChunkSlot {
    /// Low 2 bits store state (`EMPTY=0`, `INIT=1`, `ACTIVE=2`, `RECLAIMING=3`);
    /// upper bits count in-flight acquirers/resetters pinning an `ACTIVE` chunk.
    ctl: AtomicUsize,
    raw_ptr: AtomicPtr<u8>,
    raw_size: AtomicUsize,
    aligned_base: AtomicUsize,
    slots: AtomicUsize,
    free_bitmap: AtomicU64,
    reset_bitmap: AtomicU64,
    zeroed_bitmap: AtomicU64,
}

impl ReservationChunkSlot {
    const fn new() -> Self {
        Self {
            ctl: AtomicUsize::new(STATE_EMPTY),
            raw_ptr: AtomicPtr::new(core::ptr::null_mut()),
            raw_size: AtomicUsize::new(0),
            aligned_base: AtomicUsize::new(0),
            slots: AtomicUsize::new(0),
            free_bitmap: AtomicU64::new(0),
            reset_bitmap: AtomicU64::new(0),
            zeroed_bitmap: AtomicU64::new(0),
        }
    }

    #[inline]
    fn try_pin_active(&self) -> bool {
        let mut current = self.ctl.load(Ordering::Acquire);
        loop {
            if (current & STATE_MASK) != STATE_ACTIVE {
                return false;
            }
            match self.ctl.compare_exchange_weak(
                current,
                current + PIN_UNIT,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    #[inline]
    fn unpin_active(&self) {
        self.ctl.fetch_sub(PIN_UNIT, Ordering::Release);
    }

    #[inline]
    fn try_acquire(&self, chunk_slot: u16, numa_node: NumaNodeId) -> Option<*mut Segment> {
        if !self.try_pin_active() {
            return None;
        }
        let acquired = claim_free_bit(&self.free_bitmap).map(|idx| {
            let bit = 1_u64 << idx;
            let was_reset = (self.reset_bitmap.fetch_and(!bit, Ordering::AcqRel) & bit) != 0;
            let was_zeroed = (self.zeroed_bitmap.fetch_and(!bit, Ordering::AcqRel) & bit) != 0;
            let raw_ptr = self.raw_ptr.load(Ordering::Acquire);
            let aligned_base = self.aligned_base.load(Ordering::Acquire);
            // SAFETY: pin keeps the chunk active and claiming `bit` grants
            // exclusive ownership of slot `idx`.
            unsafe {
                init_claimed_slot(
                    raw_ptr,
                    aligned_base,
                    idx,
                    numa_node,
                    chunk_slot,
                    was_reset,
                    was_zeroed,
                )
            }
        });
        self.unpin_active();
        acquired
    }
}

/// Fixed-capacity global reservation chunk table embedded in
/// [`crate::BackendPools`].
pub(crate) struct GlobalReservationArena {
    chunks: [ReservationChunkSlot; MAX_GLOBAL_CHUNKS],
}

impl GlobalReservationArena {
    pub(crate) const fn new() -> Self {
        Self {
            chunks: [const { ReservationChunkSlot::new() }; MAX_GLOBAL_CHUNKS],
        }
    }

    /// Acquires a segment from an existing active chunk, or maps a new chunk
    /// into an empty slot and returns its slot 0 segment.
    ///
    /// # Safety
    ///
    /// Caller must return the segment via [`Self::release_slot`] (or the
    /// global segment pool) using the same backend `B`.
    pub(crate) unsafe fn try_acquire_or_grow<B: HasSegmentPool>(&self) -> Option<*mut Segment> {
        let numa_node = crate::numa::current_numa_node();
        // Pass 1: reuse an existing active chunk without mapping.
        for (i, chunk) in self.chunks.iter().enumerate() {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "MAX_GLOBAL_CHUNKS < u16::MAX verified by const assert"
            )]
            let chunk_slot = (i + 1) as u16;
            if let Some(seg) = chunk.try_acquire(chunk_slot, numa_node) {
                return Some(seg);
            }
        }
        // Pass 2: claim an empty slot and map a fresh chunk.
        for (i, chunk) in self.chunks.iter().enumerate() {
            if chunk
                .ctl
                .compare_exchange(STATE_EMPTY, STATE_INIT, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            let slots = DEFAULT_RESERVATION_SLOTS;
            let Some((raw_ptr, raw_size, aligned_base)) = map_chunk::<B>(slots) else {
                chunk.ctl.store(STATE_EMPTY, Ordering::Release);
                return None;
            };
            let mask = slot_mask(slots);
            // Claim slot 0 before publishing `STATE_ACTIVE` so this thread owns
            // slot 0 immediately and `purge_empty_chunks` cannot reclaim it.
            let rest_mask = mask & !1_u64;
            let zeroed_rest = if B::FRESH_MAPPINGS_ZEROED {
                rest_mask
            } else {
                0
            };
            chunk.raw_ptr.store(raw_ptr, Ordering::Release);
            chunk.raw_size.store(raw_size, Ordering::Release);
            chunk.aligned_base.store(aligned_base, Ordering::Release);
            chunk.slots.store(slots, Ordering::Release);
            chunk.reset_bitmap.store(0, Ordering::Release);
            chunk.zeroed_bitmap.store(zeroed_rest, Ordering::Release);
            chunk.free_bitmap.store(rest_mask, Ordering::Release);
            chunk.ctl.store(STATE_ACTIVE, Ordering::Release);

            #[expect(
                clippy::cast_possible_truncation,
                reason = "MAX_GLOBAL_CHUNKS < u16::MAX verified by const assert"
            )]
            let chunk_slot = (i + 1) as u16;
            // SAFETY: slot 0 was claimed exclusively above before publication.
            return Some(unsafe {
                init_claimed_slot(
                    raw_ptr,
                    aligned_base,
                    0,
                    numa_node,
                    chunk_slot,
                    false,
                    B::FRESH_MAPPINGS_ZEROED,
                )
            });
        }
        None
    }

    /// Returns a segment belonging to one of this arena's chunks.
    ///
    /// # Safety
    ///
    /// `segment` must have `arena_chunk_slot > 0` referencing a live chunk in
    /// `self` and must be exclusively owned by the caller.
    pub(crate) unsafe fn release_slot<B: HasSegmentPool>(
        &self,
        segment: *mut Segment,
        reset_backing: bool,
    ) {
        // SAFETY: caller guarantees exclusive ownership of `segment`.
        let chunk_slot = unsafe { Segment::arena_chunk_slot(segment) };
        debug_assert!(chunk_slot > 0 && (chunk_slot as usize) <= MAX_GLOBAL_CHUNKS);
        let chunk_idx = (chunk_slot as usize) - 1;
        let chunk = &self.chunks[chunk_idx];
        let aligned_base = chunk.aligned_base.load(Ordering::Acquire);
        let slots = chunk.slots.load(Ordering::Acquire);
        let offset = segment.addr() - aligned_base;
        debug_assert!(offset.is_multiple_of(SEGMENT_SIZE));
        let idx = offset / SEGMENT_SIZE;
        debug_assert!(idx < slots);
        let bit = 1_u64 << idx;

        let (is_reset, is_zeroed) = if reset_backing
            // SAFETY: caller exclusively owns `segment`.
            && unsafe { (*segment).page_reset_mask } != !1_u32
        {
            // SAFETY: caller exclusively owns `segment`.
            let (applied, zeroed) = unsafe { reset_slot_user_pages::<B>(segment) };
            (applied, applied && zeroed)
        } else {
            // SAFETY: caller exclusively owns `segment`.
            unsafe {
                let r = (*segment).page_reset_mask == !1_u32;
                let z = (*segment).page_zeroed_mask == !1_u32;
                (r, z)
            }
        };
        if is_reset {
            chunk.reset_bitmap.fetch_or(bit, Ordering::Release);
        } else {
            chunk.reset_bitmap.fetch_and(!bit, Ordering::Release);
        }
        if is_zeroed {
            chunk.zeroed_bitmap.fetch_or(bit, Ordering::Release);
        } else {
            chunk.zeroed_bitmap.fetch_and(!bit, Ordering::Release);
        }
        // Returning the bit allows `purge_empty_chunks` to reclaim the chunk.
        chunk.free_bitmap.fetch_or(bit, Ordering::Release);
    }

    /// Unmaps every active chunk whose slots are all free and unpinned,
    /// returning the exact total bytes unmapped.
    ///
    /// # Safety
    ///
    /// Caller must ensure backend `B` matches the chunks in `self`.
    pub(crate) unsafe fn purge_empty_chunks<B: HasSegmentPool>(&self) -> usize {
        let mut unmapped_bytes = 0usize;
        for chunk in &self.chunks {
            if chunk.ctl.load(Ordering::Acquire) != STATE_ACTIVE {
                continue;
            }
            let slots = chunk.slots.load(Ordering::Acquire);
            let all_mask = slot_mask(slots);
            if chunk.free_bitmap.load(Ordering::Acquire) != all_mask {
                continue;
            }
            if chunk
                .ctl
                .compare_exchange(
                    STATE_ACTIVE,
                    STATE_RECLAIMING,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                continue;
            }
            // Re-check after entering `STATE_RECLAIMING` so an acquirer that
            // claimed a bit and unpinned before our CAS is never unmapped.
            if chunk.free_bitmap.load(Ordering::Acquire) != all_mask {
                chunk.ctl.store(STATE_ACTIVE, Ordering::Release);
                continue;
            }
            let raw_ptr = chunk.raw_ptr.load(Ordering::Acquire);
            let raw_size = chunk.raw_size.load(Ordering::Acquire);
            // SAFETY: all slots are free and no acquirer can enter while
            // `ctl == STATE_RECLAIMING`.
            let released = unsafe { crate::mapping::unmap::<B>(raw_ptr, raw_size) };
            if released {
                chunk
                    .raw_ptr
                    .store(core::ptr::null_mut(), Ordering::Release);
                chunk.raw_size.store(0, Ordering::Release);
                chunk.aligned_base.store(0, Ordering::Release);
                chunk.slots.store(0, Ordering::Release);
                chunk.free_bitmap.store(0, Ordering::Release);
                chunk.reset_bitmap.store(0, Ordering::Release);
                chunk.zeroed_bitmap.store(0, Ordering::Release);
                chunk.ctl.store(STATE_EMPTY, Ordering::Release);
                unmapped_bytes = unmapped_bytes.saturating_add(raw_size);
            } else {
                chunk.ctl.store(STATE_ACTIVE, Ordering::Release);
            }
        }
        unmapped_bytes
    }

    /// Resets physical backing of unreset free slots across all active chunks.
    ///
    /// # Safety
    ///
    /// Caller must ensure backend `B` matches the chunks in `self`.
    pub(crate) unsafe fn purge_free_pages<B: HasSegmentPool>(&self) -> usize {
        let mut reset_slots = 0usize;
        for chunk in &self.chunks {
            if !chunk.try_pin_active() {
                continue;
            }
            let raw_ptr = chunk.raw_ptr.load(Ordering::Acquire);
            let aligned_base = chunk.aligned_base.load(Ordering::Acquire);
            while let Some(idx) = claim_unreset_free_bit(&chunk.free_bitmap, &chunk.reset_bitmap) {
                let bit = 1_u64 << idx;
                let slot_ptr = raw_ptr
                    .map_addr(|_| aligned_base + idx * SEGMENT_SIZE)
                    .cast::<Segment>();
                // SAFETY: pin keeps the chunk alive and claiming `bit` gives
                // exclusive ownership of this free slot.
                let (applied, zeroed) = unsafe { reset_slot_user_pages::<B>(slot_ptr) };
                if applied {
                    reset_slots += 1;
                    chunk.reset_bitmap.fetch_or(bit, Ordering::Release);
                    if zeroed {
                        chunk.zeroed_bitmap.fetch_or(bit, Ordering::Release);
                    } else {
                        chunk.zeroed_bitmap.fetch_and(!bit, Ordering::Release);
                    }
                }
                chunk.free_bitmap.fetch_or(bit, Ordering::Release);
            }
            chunk.unpin_active();
        }
        reset_slots
    }
}
