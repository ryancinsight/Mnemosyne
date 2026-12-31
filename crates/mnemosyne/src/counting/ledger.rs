//! Opt-in pointer-identity allocation ledger for global and direct Mnemosyne
//! footprint attribution.
//!
//! Outside an open [`measure_ledger`] window, each allocator call performs a
//! single `SeqCst` load and branch with no stores or slot traversal.

use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, AtomicUsize, Ordering};

/// Even values are closed; odd values identify one open measurement window.
static WINDOW_EPOCH: AtomicUsize = AtomicUsize::new(0);
/// Allocator and direct-provider events admitted before a window closes.
static ACTIVE_EVENTS: AtomicUsize = AtomicUsize::new(0);
/// Serializes `measure_ledger` calls so concurrent windows cannot wipe or wedge state.
static LEDGER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const LEDGER_SLOTS: usize = 2_048;

/// Static sentinel address marking a ledger slot undergoing exclusive mutation
/// (recycling, free-size read, or an in-flight `realloc`). Because this lives
/// in static storage, no heap allocator can ever return its address.
static BUSY_SENTINEL: u8 = 0;

/// Static sentinel address marking a fresh ledger slot that has not yet been
/// published by the monotonic cursor (`next`). Keeping unclaimed slots distinct
/// from `null` (freed and eligible for recycling) ensures the recycling scan
/// can never steal a slot concurrently reserved by `next.fetch_add(1)` before
/// its size and pointer are written.
static UNCLAIMED_SENTINEL: u8 = 0;

#[inline(always)]
const fn busy_ptr() -> *mut u8 {
    core::ptr::addr_of!(BUSY_SENTINEL).cast_mut()
}

#[inline(always)]
const fn unclaimed_ptr() -> *mut u8 {
    core::ptr::addr_of!(UNCLAIMED_SENTINEL).cast_mut()
}

struct AllocationCounter {
    allocations: AtomicUsize,
    live: AtomicIsize,
    peak: AtomicIsize,
    sizes: [AtomicUsize; LEDGER_SLOTS],
    pointers: [AtomicPtr<u8>; LEDGER_SLOTS],
    next: AtomicUsize,
    recycled_hint: AtomicBool,
    dropped: AtomicUsize,
}

impl AllocationCounter {
    const fn new() -> Self {
        Self {
            allocations: AtomicUsize::new(0),
            live: AtomicIsize::new(0),
            peak: AtomicIsize::new(0),
            sizes: [const { AtomicUsize::new(0) }; LEDGER_SLOTS],
            pointers: [const { AtomicPtr::new(unclaimed_ptr()) }; LEDGER_SLOTS],
            next: AtomicUsize::new(0),
            recycled_hint: AtomicBool::new(false),
            dropped: AtomicUsize::new(0),
        }
    }

    fn reset(&self) {
        // Reset every slot to `unclaimed_ptr()` before resetting the cursor so
        // an unpublished monotonic slot neither exposes an older window's
        // pointer nor looks like a freed (`null`) slot eligible for recycling.
        let unclaimed = unclaimed_ptr();
        for pointer in &self.pointers {
            pointer.store(unclaimed, Ordering::Relaxed);
        }
        self.allocations.store(0, Ordering::Relaxed);
        self.live.store(0, Ordering::Relaxed);
        self.peak.store(0, Ordering::Relaxed);
        self.next.store(0, Ordering::Relaxed);
        self.recycled_hint.store(false, Ordering::Relaxed);
        self.dropped.store(0, Ordering::Relaxed);
    }

    fn push(&self, pointer: *mut u8, size: usize) -> bool {
        if self.next.load(Ordering::Relaxed) < LEDGER_SLOTS {
            let slot = self.next.fetch_add(1, Ordering::Relaxed);
            if slot < LEDGER_SLOTS {
                self.sizes[slot].store(size, Ordering::Relaxed);
                self.pointers[slot].store(pointer, Ordering::Release);
                return true;
            }
        }
        // Once the monotonic cursor saturates, reclaim any slot cleared by `release_busy`.
        // Transition `null -> busy` first so `sizes[idx]` is written under exclusive
        // slot ownership before `pointer` is published with `Release`.
        if self.recycled_hint.load(Ordering::Acquire) {
            let busy = busy_ptr();
            for idx in 0..LEDGER_SLOTS {
                if self.pointers[idx].load(Ordering::Relaxed).is_null()
                    && self.pointers[idx]
                        .compare_exchange(
                            core::ptr::null_mut(),
                            busy,
                            Ordering::AcqRel,
                            Ordering::Relaxed,
                        )
                        .is_ok()
                {
                    self.sizes[idx].store(size, Ordering::Relaxed);
                    self.pointers[idx].store(pointer, Ordering::Release);
                    return true;
                }
            }
        }
        self.dropped.fetch_add(1, Ordering::Relaxed);
        false
    }

    /// Claims `pointer`'s slot by transitioning `pointer -> busy_ptr()`, reading
    /// its size under exclusive slot ownership. The caller must either publish a
    /// replacement (`record_realloc_claimed`), restore `pointer` (`restore`), or
    /// free the slot (`release_busy`).
    fn claim(&self, pointer: *mut u8) -> Option<(usize, usize)> {
        let busy = busy_ptr();
        if pointer.is_null() || pointer == busy || pointer == unclaimed_ptr() {
            return None;
        }
        let filled = self.next.load(Ordering::Acquire).min(LEDGER_SLOTS);
        for slot in 0..filled {
            if self.pointers[slot].load(Ordering::Relaxed) == pointer
                && self.pointers[slot]
                    .compare_exchange(pointer, busy, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
            {
                let size = self.sizes[slot].load(Ordering::Relaxed);
                return Some((slot, size));
            }
        }
        None
    }

    fn release_busy(&self, slot: usize) {
        self.pointers[slot].store(core::ptr::null_mut(), Ordering::Release);
        self.recycled_hint.store(true, Ordering::Release);
    }

    fn restore(&self, slot: usize, pointer: *mut u8) {
        self.pointers[slot].store(pointer, Ordering::Release);
    }

    fn track(&self, delta: isize) {
        // Wrapping add prevents signed-overflow panics inside GlobalAlloc / extern "C" hooks.
        let live = self
            .live
            .fetch_add(delta, Ordering::Relaxed)
            .wrapping_add(delta);
        self.peak.fetch_max(live, Ordering::Relaxed);
    }

    fn record_alloc(&self, pointer: *mut u8, size: usize) {
        self.allocations.fetch_add(1, Ordering::Relaxed);
        let Ok(delta) = isize::try_from(size) else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if self.push(pointer, size) {
            self.track(delta);
        }
    }

    fn record_free(&self, pointer: *mut u8) {
        if let Some((slot, size)) = self.claim(pointer) {
            self.release_busy(slot);
            let Ok(delta) = isize::try_from(size) else {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            };
            self.track(-delta);
        }
    }

    fn record_realloc_claimed(
        &self,
        old: Option<(usize, usize)>,
        new_pointer: *mut u8,
        new_size: usize,
    ) {
        self.allocations.fetch_add(1, Ordering::Relaxed);
        let Ok(new_delta) = isize::try_from(new_size) else {
            if let Some((old_slot, old_size)) = old {
                self.release_busy(old_slot);
                if let Ok(old_delta) = isize::try_from(old_size) {
                    self.track(-old_delta);
                }
            }
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if let Some((old_slot, old_size)) = old {
            let Ok(old_delta) = isize::try_from(old_size) else {
                self.release_busy(old_slot);
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            };
            // Reuse the exclusively held busy slot directly so in-place/steady
            // reallocs never exhaust slots and cannot be hijacked mid-realloc.
            self.sizes[old_slot].store(new_size, Ordering::Relaxed);
            self.pointers[old_slot].store(new_pointer, Ordering::Release);
            self.track(new_delta.wrapping_sub(old_delta));
        } else if self.push(new_pointer, new_size) {
            self.track(new_delta);
        }
    }

    fn snapshot(&self) -> LedgerSnapshot {
        let filled = self.next.load(Ordering::Acquire).min(LEDGER_SLOTS);
        let busy = busy_ptr();
        let unclaimed = unclaimed_ptr();
        let mut blocks = Vec::<(usize, usize)>::new();
        for slot in 0..filled {
            let ptr = self.pointers[slot].load(Ordering::Acquire);
            if !ptr.is_null() && ptr != busy && ptr != unclaimed {
                let size = self.sizes[slot].load(Ordering::Relaxed);
                match blocks.iter_mut().find(|(candidate, _)| *candidate == size) {
                    Some((_, count)) => *count += 1,
                    None => blocks.push((size, 1)),
                }
            }
        }
        blocks.sort_unstable_by(|left, right| right.cmp(left));

        let retained = self.live.load(Ordering::Relaxed);
        let dropped = self.dropped.load(Ordering::Relaxed);
        LedgerSnapshot {
            allocations: self.allocations.load(Ordering::Relaxed),
            peak: self.peak.load(Ordering::Relaxed),
            retained,
            dropped,
            blocks,
        }
    }
}

static GLOBAL_ALLOCATIONS: AllocationCounter = AllocationCounter::new();
static DIRECT_ALLOCATIONS: AllocationCounter = AllocationCounter::new();

struct EventGuard(bool);

impl EventGuard {
    #[inline]
    fn enter() -> Self {
        // Dekker/SeqCst synchronization with `close_window` prevents store-load
        // reordering between `ACTIVE_EVENTS` and `WINDOW_EPOCH` on ARM64.
        let epoch = WINDOW_EPOCH.load(Ordering::SeqCst);
        if epoch & 1 == 0 {
            return Self(false);
        }
        ACTIVE_EVENTS.fetch_add(1, Ordering::SeqCst);
        if WINDOW_EPOCH.load(Ordering::SeqCst) == epoch {
            Self(true)
        } else {
            ACTIVE_EVENTS.fetch_sub(1, Ordering::SeqCst);
            Self(false)
        }
    }

    #[inline]
    fn active(&self) -> bool {
        self.0
    }
}

impl Drop for EventGuard {
    #[inline]
    fn drop(&mut self) {
        if self.0 {
            ACTIVE_EVENTS.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// A [`GlobalAlloc`] that forwards verbatim to `A` and records pointer
/// identities and sizes into the global ledger while a [`measure_ledger`]
/// window is open.
#[repr(transparent)]
#[derive(Debug, Default)]
pub struct LedgerAllocator<A>(A);

impl<A> LedgerAllocator<A> {
    /// Wraps `inner`. `const`, so the wrapper can initialize a `static`.
    #[must_use]
    pub const fn new(inner: A) -> Self {
        Self(inner)
    }
}

// SAFETY: every method forwards to `A` unchanged; the ledger only observes
// successful block identities and sizes without allocating or panicking.
unsafe impl<A: GlobalAlloc> GlobalAlloc for LedgerAllocator<A> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let guard = EventGuard::enter();
        // SAFETY: the caller supplies a valid layout forwarded verbatim.
        let pointer = unsafe { self.0.alloc(layout) };
        if guard.active() && !pointer.is_null() {
            GLOBAL_ALLOCATIONS.record_alloc(pointer, layout.size());
        }
        pointer
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let guard = EventGuard::enter();
        // SAFETY: the caller supplies a valid layout forwarded verbatim.
        let pointer = unsafe { self.0.alloc_zeroed(layout) };
        if guard.active() && !pointer.is_null() {
            GLOBAL_ALLOCATIONS.record_alloc(pointer, layout.size());
        }
        pointer
    }

    #[inline]
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let guard = EventGuard::enter();
        if guard.active() {
            GLOBAL_ALLOCATIONS.record_free(pointer);
        }
        // SAFETY: the caller preserves the live pointer and matching layout.
        unsafe { self.0.dealloc(pointer, layout) };
    }

    #[inline]
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let guard = EventGuard::enter();
        let old = guard
            .active()
            .then(|| GLOBAL_ALLOCATIONS.claim(pointer))
            .flatten();
        // SAFETY: the caller preserves the live source block and target size.
        let replacement = unsafe { self.0.realloc(pointer, layout, new_size) };
        if guard.active() && !replacement.is_null() {
            GLOBAL_ALLOCATIONS.record_realloc_claimed(old, replacement, new_size);
        } else if let Some((slot, _)) = old {
            // A failed realloc leaves the source allocation live.
            GLOBAL_ALLOCATIONS.restore(slot, pointer);
        }
        replacement
    }
}

unsafe extern "C" fn direct_alloc_hook(pointer: *mut core::ffi::c_void, size: usize) {
    let guard = EventGuard::enter();
    if guard.active() && !pointer.is_null() && size != 0 {
        DIRECT_ALLOCATIONS.record_alloc(pointer.cast(), size);
    }
}

unsafe extern "C" fn direct_free_hook(pointer: *mut core::ffi::c_void, _size: usize) {
    let guard = EventGuard::enter();
    if guard.active() && !pointer.is_null() {
        DIRECT_ALLOCATIONS.record_free(pointer.cast());
    }
}

/// RAII guard that registers direct Mnemosyne alloc/free hooks into the
/// [`measure_ledger`] direct counter and clears them on drop.
pub struct DirectLedgerHooks;

impl DirectLedgerHooks {
    /// Install direct Mnemosyne alloc/free hooks for the lifetime of this guard.
    #[must_use]
    pub fn install() -> Self {
        crate::register_alloc_hook(Some(direct_alloc_hook));
        crate::register_free_hook(Some(direct_free_hook));
        Self
    }
}

impl Drop for DirectLedgerHooks {
    fn drop(&mut self) {
        crate::register_alloc_hook(None);
        crate::register_free_hook(None);
    }
}

struct OpenWindow {
    active: bool,
}

impl OpenWindow {
    fn start() -> Self {
        let epoch = WINDOW_EPOCH.load(Ordering::SeqCst);
        assert_eq!(
            epoch & 1,
            0,
            "allocation window opened while another window was active"
        );
        assert_eq!(
            ACTIVE_EVENTS.load(Ordering::SeqCst),
            0,
            "allocation window opened with events still active"
        );
        GLOBAL_ALLOCATIONS.reset();
        DIRECT_ALLOCATIONS.reset();
        let cas = WINDOW_EPOCH.compare_exchange(
            epoch,
            epoch.wrapping_add(1),
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        assert!(
            cas.is_ok(),
            "allocation window opened while another window was active"
        );
        Self { active: true }
    }

    fn finish(mut self) {
        close_window();
        self.active = false;
    }
}

impl Drop for OpenWindow {
    fn drop(&mut self) {
        if self.active {
            close_window();
        }
    }
}

fn close_window() {
    let epoch = WINDOW_EPOCH.load(Ordering::SeqCst);
    assert_eq!(
        epoch & 1,
        1,
        "allocation window closed from an inactive state"
    );
    let _ = WINDOW_EPOCH.compare_exchange(
        epoch,
        epoch.wrapping_add(1),
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
    while ACTIVE_EVENTS.load(Ordering::SeqCst) != 0 {
        core::hint::spin_loop();
    }
}

/// Snapshot of one pointer-identity ledger (global or direct Mnemosyne).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LedgerSnapshot {
    allocations: usize,
    peak: isize,
    retained: isize,
    dropped: usize,
    blocks: Vec<(usize, usize)>,
}

impl LedgerSnapshot {
    /// Total allocation and reallocation events recorded during the window.
    #[must_use]
    pub fn allocations(&self) -> usize {
        self.allocations
    }

    /// Peak signed live-byte delta during the window.
    #[must_use]
    pub fn peak(&self) -> isize {
        self.peak
    }

    /// Signed live-byte delta remaining at window close.
    #[must_use]
    pub fn retained(&self) -> isize {
        self.retained
    }

    /// Number of events that could not fit in the fixed-size slot ledger.
    #[must_use]
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Live `(size_bytes, count)` buckets sorted descending by size.
    #[must_use]
    pub fn blocks(&self) -> &[(usize, usize)] {
        &self.blocks
    }

    /// Live block count for an exact byte size.
    #[must_use]
    pub fn block_count(&self, size: usize) -> usize {
        self.blocks
            .iter()
            .find_map(|(candidate, count)| (*candidate == size).then_some(*count))
            .unwrap_or(0)
    }

    /// Total number of live blocks across all size buckets.
    #[must_use]
    pub fn total_blocks(&self) -> usize {
        self.blocks.iter().map(|(_, count)| count).sum()
    }
}

/// Paired global and direct Mnemosyne snapshots captured by [`measure_ledger`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FootprintSnapshot {
    /// Allocations observed through [`LedgerAllocator`].
    pub global: LedgerSnapshot,
    /// Allocations observed through [`DirectLedgerHooks`].
    pub direct: LedgerSnapshot,
}

/// Opens a serialized global + direct pointer-identity measurement window,
/// runs `body`, drains in-flight events, and returns both snapshots.
pub fn measure_ledger<R>(body: impl FnOnce() -> R) -> (R, FootprintSnapshot) {
    let _lock = LEDGER_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let window = OpenWindow::start();
    let output = body();
    window.finish();
    (
        output,
        FootprintSnapshot {
            global: GLOBAL_ALLOCATIONS.snapshot(),
            direct: DIRECT_ALLOCATIONS.snapshot(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{AllocationCounter, Ordering, WINDOW_EPOCH, measure_ledger};

    #[test]
    fn reset_hides_stale_slots_from_an_unpublished_current_slot() {
        static COUNTER: AllocationCounter = AllocationCounter::new();
        let mut byte = 0u8;
        let pointer = core::ptr::from_mut(&mut byte);

        COUNTER.reset();
        COUNTER.record_alloc(pointer, 64);
        COUNTER.reset();
        COUNTER.next.store(1, Ordering::Relaxed);
        COUNTER.record_free(pointer);

        assert_eq!(COUNTER.live.load(Ordering::Relaxed), 0);
        assert_eq!(
            COUNTER.pointers[0].load(Ordering::Acquire),
            super::unclaimed_ptr()
        );
    }

    #[test]
    fn recycling_cannot_steal_unpublished_monotonic_slot() {
        static COUNTER: AllocationCounter = AllocationCounter::new();
        COUNTER.reset();

        let mut backing = alloc::vec![0u8; super::LEDGER_SLOTS + 2];
        let base = backing.as_mut_ptr();
        // Fill all slots except the final one, then free slot 0 so
        // `recycled_hint` becomes true before the cursor saturates.
        for i in 0..(super::LEDGER_SLOTS - 1) {
            COUNTER.record_alloc(unsafe { base.add(i) }, 16);
        }
        let freed_ptr = base;
        let recycler_ptr = unsafe { base.add(super::LEDGER_SLOTS) };
        let last_monotonic_ptr = unsafe { base.add(super::LEDGER_SLOTS - 1) };
        COUNTER.record_free(freed_ptr);

        // Simulate a thread that reserved the final monotonic slot
        // (`LEDGER_SLOTS - 1`) via `next.fetch_add(1)` and paused before
        // publishing `sizes[last]` and `pointers[last]`.
        let reserved_slot = COUNTER.next.fetch_add(1, Ordering::Relaxed);
        assert_eq!(reserved_slot, super::LEDGER_SLOTS - 1);

        // A concurrent pusher sees `next >= LEDGER_SLOTS` and `recycled_hint`.
        // It must take the freed slot 0, never the unpublished `reserved_slot`.
        COUNTER.record_alloc(recycler_ptr, 48);
        assert_eq!(
            COUNTER.pointers[reserved_slot].load(Ordering::Acquire),
            super::unclaimed_ptr(),
            "recycling scan must not steal an unpublished monotonic slot"
        );
        assert_eq!(COUNTER.pointers[0].load(Ordering::Acquire), recycler_ptr);

        // Now the paused monotonic pusher completes its write into `reserved_slot`.
        COUNTER.sizes[reserved_slot].store(32, Ordering::Relaxed);
        COUNTER.pointers[reserved_slot].store(last_monotonic_ptr, Ordering::Release);
        COUNTER.allocations.fetch_add(1, Ordering::Relaxed);
        COUNTER.track(32);

        let snap = COUNTER.snapshot();
        assert_eq!(snap.dropped(), 0);
        assert_eq!(snap.total_blocks(), super::LEDGER_SLOTS);
        assert_eq!(snap.block_count(48), 1);
        assert_eq!(snap.block_count(32), 1);
        assert_eq!(snap.block_count(16), super::LEDGER_SLOTS - 2);
    }

    #[test]
    fn claimed_realloc_identity_cannot_consume_a_reused_address() {
        static COUNTER: AllocationCounter = AllocationCounter::new();
        let mut old_byte = 0u8;
        let mut replacement_byte = 0u8;
        let old_pointer = core::ptr::from_mut(&mut old_byte);
        let replacement_pointer = core::ptr::from_mut(&mut replacement_byte);

        COUNTER.reset();
        COUNTER.record_alloc(old_pointer, 64);
        let old = COUNTER
            .claim(old_pointer)
            .expect("the realloc source must be tracked");
        COUNTER.record_alloc(old_pointer, 32);
        COUNTER.record_realloc_claimed(Some(old), replacement_pointer, 128);

        let (_, reused_size) = COUNTER
            .claim(old_pointer)
            .expect("the reused address must retain its own identity");
        let (_, replacement_size) = COUNTER
            .claim(replacement_pointer)
            .expect("the realloc result must be tracked independently");
        assert_eq!(reused_size, 32);
        assert_eq!(replacement_size, 128);
    }

    #[test]
    fn failed_realloc_restores_the_claimed_source() {
        static COUNTER: AllocationCounter = AllocationCounter::new();
        let mut byte = 0u8;
        let pointer = core::ptr::from_mut(&mut byte);

        COUNTER.reset();
        COUNTER.record_alloc(pointer, 64);
        let (slot, size) = COUNTER
            .claim(pointer)
            .expect("the realloc source must be tracked");
        COUNTER.restore(slot, pointer);

        let (_, restored_size) = COUNTER
            .claim(pointer)
            .expect("a failed realloc must leave its source tracked");
        assert_eq!(restored_size, size);
        assert_eq!(COUNTER.live.load(Ordering::Relaxed), 64);
    }

    #[test]
    fn measure_ledger_closes_epoch_on_unwind() {
        let (_, snap) = measure_ledger(|| 42_usize);
        assert_eq!(snap.global.dropped(), 0);
        assert_eq!(snap.direct.dropped(), 0);
        assert_eq!(WINDOW_EPOCH.load(Ordering::Acquire) & 1, 0);

        let panic = std::panic::catch_unwind(|| {
            let _ = measure_ledger(|| -> () { panic!("ledger unwind") });
        });
        assert!(panic.is_err());
        assert_eq!(WINDOW_EPOCH.load(Ordering::Acquire) & 1, 0);
    }

    #[test]
    fn recycles_slots_past_capacity_and_serializes_concurrent_windows() {
        static COUNTER: AllocationCounter = AllocationCounter::new();
        COUNTER.reset();
        let mut bytes = [0u8; 4];
        let base = bytes.as_mut_ptr();
        let iterations = if cfg!(miri) {
            COUNTER.next.store(super::LEDGER_SLOTS, Ordering::Relaxed);
            for slot in 0..8 {
                COUNTER.release_busy(slot);
            }
            24
        } else {
            super::LEDGER_SLOTS + 256
        };
        for i in 0..iterations {
            let ptr = unsafe { base.add(i & 3) };
            COUNTER.record_alloc(ptr, 32);
            COUNTER.record_free(ptr);
        }
        let snap = COUNTER.snapshot();
        assert_eq!(snap.dropped(), 0);
        assert_eq!(snap.retained(), 0);
        assert_eq!(snap.total_blocks(), 0);

        let handles: alloc::vec::Vec<_> = (0..4)
            .map(|id| {
                std::thread::spawn(move || {
                    let (out, s) = measure_ledger(|| id + 1);
                    assert_eq!(out, id + 1);
                    assert_eq!(s.global.dropped(), 0);
                })
            })
            .collect();
        for h in handles {
            h.join().expect("concurrent measure_ledger must not panic");
        }
    }

    #[test]
    fn claimed_realloc_slot_cannot_be_hijacked_while_saturated() {
        static COUNTER: AllocationCounter = AllocationCounter::new();
        COUNTER.reset();

        // Fill all LEDGER_SLOTS, then free slot 1 so `recycled_hint` is true
        // and the cursor is saturated.
        let mut backing = alloc::vec![0u8; super::LEDGER_SLOTS + 4];
        let base = backing.as_mut_ptr();
        for i in 0..super::LEDGER_SLOTS {
            let ptr = unsafe { base.add(i) };
            COUNTER.record_alloc(ptr, 16);
        }
        let target_ptr = unsafe { base.add(0) };
        let freed_ptr = unsafe { base.add(1) };
        let intruder_ptr = unsafe { base.add(super::LEDGER_SLOTS) };
        let replacement_ptr = unsafe { base.add(super::LEDGER_SLOTS + 1) };

        COUNTER.record_free(freed_ptr);
        // Claim slot 0 for an in-flight realloc; slot 0 must stay BUSY and
        // never be recycled to `intruder_ptr`.
        let claimed = COUNTER
            .claim(target_ptr)
            .expect("target slot must be claimed");
        assert_eq!(claimed, (0, 16));

        // Intruder must take freed slot 1, not slot 0.
        COUNTER.record_alloc(intruder_ptr, 48);
        COUNTER.record_realloc_claimed(Some(claimed), replacement_ptr, 64);

        let snap = COUNTER.snapshot();
        assert_eq!(snap.dropped(), 0);
        assert_eq!(snap.total_blocks(), super::LEDGER_SLOTS);
        assert_eq!(snap.block_count(48), 1);
        assert_eq!(snap.block_count(64), 1);
        assert_eq!(snap.block_count(16), super::LEDGER_SLOTS - 2);
        let expected_retained =
            isize::try_from((super::LEDGER_SLOTS - 2) * 16 + 48 + 64).expect("fits isize");
        assert_eq!(snap.retained(), expected_retained);
    }

    #[test]
    fn concurrent_saturated_recycling_preserves_exact_live_balance() {
        static COUNTER: AllocationCounter = AllocationCounter::new();
        COUNTER.reset();

        const THREADS: usize = if cfg!(miri) { 2 } else { 4 };
        const PER_THREAD_SLOTS: usize = if cfg!(miri) { 4 } else { 64 };
        const ROUNDS: usize = if cfg!(miri) { 4 } else { 40 }; // non-Miri: 4 * 64 * 40 = 10,240 >> LEDGER_SLOTS (2,048)
        let backing = alloc::vec![0u8; THREADS * PER_THREAD_SLOTS * 2];
        let base_addr = backing.as_ptr().addr();

        if cfg!(miri) {
            // Saturate the monotonic cursor directly and open a small recycled
            // pool so Miri checks concurrent saturated recycling + Strict
            // Provenance in O(THREADS * PER_THREAD_SLOTS) instead of O(N^2).
            COUNTER.next.store(super::LEDGER_SLOTS, Ordering::Relaxed);
            for slot in 0..(THREADS * PER_THREAD_SLOTS * 2) {
                COUNTER.release_busy(slot);
            }
        }
        let baseline_allocs = COUNTER.allocations.load(Ordering::Relaxed);

        std::thread::scope(|scope| {
            for tid in 0..THREADS {
                scope.spawn(move || {
                    for round in 0..ROUNDS {
                        for slot in 0..PER_THREAD_SLOTS {
                            let idx = tid * PER_THREAD_SLOTS + slot;
                            let ptr = core::ptr::without_provenance_mut::<u8>(base_addr + idx);
                            let alt = core::ptr::without_provenance_mut::<u8>(
                                base_addr + THREADS * PER_THREAD_SLOTS + idx,
                            );
                            let size = 16 + ((round + slot + tid) % 7) * 8;
                            let grown = size + 32;
                            COUNTER.record_alloc(ptr, size);
                            let old = COUNTER.claim(ptr);
                            COUNTER.record_realloc_claimed(old, alt, grown);
                            COUNTER.record_free(alt);
                        }
                    }
                });
            }
        });

        let snap = COUNTER.snapshot();
        assert_eq!(
            snap.dropped(),
            0,
            "no events should drop under bounded concurrency"
        );
        assert_eq!(snap.retained(), 0, "all allocated blocks were freed");
        assert_eq!(snap.total_blocks(), 0, "no live slots should remain");
        assert_eq!(
            snap.allocations() - baseline_allocs,
            THREADS * PER_THREAD_SLOTS * ROUNDS * 2
        );
    }
}
