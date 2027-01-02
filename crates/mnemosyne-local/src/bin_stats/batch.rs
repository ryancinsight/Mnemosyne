use core::mem::{align_of, size_of};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use mnemosyne_core::constants::NUM_SIZE_CLASSES;

/// Producer-side per-class counters isolated on one 64-byte cache line so
/// flushes update both `alloc_count` and `requested_bytes` in a single line
/// fetch without false sharing against neighboring classes or deallocations.
#[repr(align(64))]
pub(super) struct AllocClassCounters {
    pub(super) alloc_count: AtomicU64,
    pub(super) requested_bytes: AtomicU64,
}

impl AllocClassCounters {
    const fn new() -> Self {
        Self {
            alloc_count: AtomicU64::new(0),
            requested_bytes: AtomicU64::new(0),
        }
    }
}

/// Consumer-side per-class counter isolated on its own 64-byte cache line to
/// prevent producer-vs-consumer false sharing on the same size class.
#[repr(align(64))]
pub(super) struct DeallocClassCounter {
    pub(super) dealloc_count: AtomicU64,
}

impl DeallocClassCounter {
    const fn new() -> Self {
        Self {
            dealloc_count: AtomicU64::new(0),
        }
    }
}

// Process-wide cache-line-aligned per-class atomic arrays (3,328 B BSS each
// for 52 size classes). Allocation bytes are derived from the immutable class
// stride when a snapshot is read.
pub(super) static ALLOC_COUNTERS: [AllocClassCounters; NUM_SIZE_CLASSES] =
    [const { AllocClassCounters::new() }; NUM_SIZE_CLASSES];
pub(super) static DEALLOC_COUNTERS: [DeallocClassCounter; NUM_SIZE_CLASSES] =
    [const { DeallocClassCounter::new() }; NUM_SIZE_CLASSES];

/// Process-wide reset generation counter. Incremented on every `reset_bin_stats()`.
///
/// Each TLS batch records the generation it was started in. When a flush
/// observes that this counter has advanced, the batch is discarded rather
/// than adding stale pre-reset counts or requested bytes to the fresh global
/// arrays.
pub(super) static RESET_GENERATION: AtomicU32 = AtomicU32::new(0);

// Sixteen direct-mapped entries with a folded index keep all power-of-two
// size classes (16 B..16 KiB) in distinct slots without mod-8 collision
// thrashing, while keeping the per-thread footprint bounded at 384 bytes.
// A class collision flushes the displaced entry; it never drops observations.
const PENDING_SLOTS: usize = 16;
pub(super) const FLUSH_BATCH: u16 = 64;
const EMPTY_CLASS: u16 = u16::MAX;

#[inline(always)]
const fn slot_index(class: u16) -> usize {
    let c = class as usize;
    (c ^ (c >> 2)) & (PENDING_SLOTS - 1)
}

const _: () = assert!(PENDING_SLOTS.is_power_of_two());
const _: () = assert!(FLUSH_BATCH > 0);
const _: () = assert!(NUM_SIZE_CLASSES < 0xFFFF); // fits below EMPTY_CLASS (u16::MAX)
const _: () = assert!(align_of::<AllocClassCounters>() == 64);
const _: () = assert!(size_of::<AllocClassCounters>() == 64);
const _: () = assert!(align_of::<DeallocClassCounter>() == 64);
const _: () = assert!(size_of::<DeallocClassCounter>() == 64);
const _: () = assert!(size_of::<PendingAlloc>() == 16);
const _: () = assert!(size_of::<PendingDealloc>() == 8);
const _: () = assert!(size_of::<ThreadBinStats>() == 384);

#[derive(Clone, Copy)]
pub(super) struct PendingAlloc {
    pub(super) class: u16,
    pub(super) count: u16,
    /// The `RESET_GENERATION` value when this slot was first populated.
    /// If the global generation has since advanced, this batch is stale
    /// and will be discarded rather than flushed.
    generation: u32,
    pub(super) requested_bytes: u64,
}

impl PendingAlloc {
    pub(super) const fn new() -> Self {
        Self {
            class: EMPTY_CLASS,
            count: 0,
            generation: 0,
            requested_bytes: 0,
        }
    }

    #[inline(always)]
    pub(super) fn record(
        &mut self,
        class: u16,
        adjusted_bytes: u64,
        global: &[AllocClassCounters; NUM_SIZE_CLASSES],
    ) {
        if self.class != class {
            self.flush(global);
            self.class = class;
            // Stamp the generation when starting a new accumulation slot.
            self.generation = RESET_GENERATION.load(Ordering::Relaxed);
        }

        self.count += 1;
        self.requested_bytes = self.requested_bytes.saturating_add(adjusted_bytes);
        if self.count == FLUSH_BATCH {
            self.flush_keep_class(global);
        }
    }

    #[cold]
    #[inline(never)]
    pub(super) fn flush(&mut self, global: &[AllocClassCounters; NUM_SIZE_CLASSES]) {
        if self.count != 0 {
            let current_gen = RESET_GENERATION.load(Ordering::Relaxed);
            let class_idx = usize::from(self.class);
            if current_gen == self.generation && class_idx < NUM_SIZE_CLASSES {
                let entry = &global[class_idx];
                entry
                    .alloc_count
                    .fetch_add(u64::from(self.count), Ordering::Relaxed);
                entry
                    .requested_bytes
                    .fetch_add(self.requested_bytes, Ordering::Relaxed);
            }
            // Always reset regardless of whether we flushed.
            self.count = 0;
            self.requested_bytes = 0;
            self.class = EMPTY_CLASS;
        }
    }

    #[cold]
    #[inline(never)]
    fn flush_keep_class(&mut self, global: &[AllocClassCounters; NUM_SIZE_CLASSES]) {
        let current_gen = RESET_GENERATION.load(Ordering::Relaxed);
        let class_idx = usize::from(self.class);
        if current_gen == self.generation && class_idx < NUM_SIZE_CLASSES {
            let entry = &global[class_idx];
            entry
                .alloc_count
                .fetch_add(u64::from(self.count), Ordering::Relaxed);
            entry
                .requested_bytes
                .fetch_add(self.requested_bytes, Ordering::Relaxed);
        }
        self.count = 0;
        self.requested_bytes = 0;
        self.generation = current_gen;
    }
}

#[derive(Clone, Copy)]
pub(super) struct PendingDealloc {
    pub(super) class: u16,
    pub(super) count: u16,
    /// The `RESET_GENERATION` value when this slot was first populated.
    generation: u32,
}

impl PendingDealloc {
    pub(super) const fn new() -> Self {
        Self {
            class: EMPTY_CLASS,
            count: 0,
            generation: 0,
        }
    }

    #[inline(always)]
    pub(super) fn record(&mut self, class: u16, global: &[DeallocClassCounter; NUM_SIZE_CLASSES]) {
        if self.class != class {
            self.flush(global);
            self.class = class;
            self.generation = RESET_GENERATION.load(Ordering::Relaxed);
        }

        self.count += 1;
        if self.count == FLUSH_BATCH {
            self.flush_keep_class(global);
        }
    }

    #[cold]
    #[inline(never)]
    pub(super) fn flush(&mut self, global: &[DeallocClassCounter; NUM_SIZE_CLASSES]) {
        if self.count != 0 {
            let current_gen = RESET_GENERATION.load(Ordering::Relaxed);
            let class_idx = usize::from(self.class);
            if current_gen == self.generation && class_idx < NUM_SIZE_CLASSES {
                global[class_idx]
                    .dealloc_count
                    .fetch_add(u64::from(self.count), Ordering::Relaxed);
            }
            self.count = 0;
            self.class = EMPTY_CLASS;
        }
    }

    #[cold]
    #[inline(never)]
    fn flush_keep_class(&mut self, global: &[DeallocClassCounter; NUM_SIZE_CLASSES]) {
        let current_gen = RESET_GENERATION.load(Ordering::Relaxed);
        let class_idx = usize::from(self.class);
        if current_gen == self.generation && class_idx < NUM_SIZE_CLASSES {
            global[class_idx]
                .dealloc_count
                .fetch_add(u64::from(self.count), Ordering::Relaxed);
        }
        self.count = 0;
        self.generation = current_gen;
    }
}

struct ThreadBinStats {
    alloc: [PendingAlloc; PENDING_SLOTS],
    dealloc: [PendingDealloc; PENDING_SLOTS],
}

impl ThreadBinStats {
    const fn new() -> Self {
        Self {
            alloc: [PendingAlloc::new(); PENDING_SLOTS],
            dealloc: [PendingDealloc::new(); PENDING_SLOTS],
        }
    }

    #[inline(always)]
    fn record_alloc(&mut self, class: u16, adjusted_bytes: u64) {
        self.alloc[slot_index(class)].record(class, adjusted_bytes, &ALLOC_COUNTERS);
    }

    #[inline(always)]
    fn record_dealloc(&mut self, class: u16) {
        self.dealloc[slot_index(class)].record(class, &DEALLOC_COUNTERS);
    }

    #[inline]
    fn flush(&mut self) {
        for pending in &mut self.alloc {
            pending.flush(&ALLOC_COUNTERS);
        }
        for pending in &mut self.dealloc {
            pending.flush(&DEALLOC_COUNTERS);
        }
    }
}

impl Drop for ThreadBinStats {
    fn drop(&mut self) {
        let _ = THREAD_STATS_PTR.try_with(|cell| cell.set(core::ptr::null_mut()));
        self.flush();
    }
}

std::thread_local! {
    static THREAD_STATS_PTR: core::cell::Cell<*mut ThreadBinStats> =
        const { core::cell::Cell::new(core::ptr::null_mut()) };
    static THREAD_STATS: core::cell::UnsafeCell<ThreadBinStats> =
        const { core::cell::UnsafeCell::new(ThreadBinStats::new()) };
}

#[inline]
pub(super) fn allocation_bytes(alloc_count: u64, block_size: usize) -> u64 {
    alloc_count.saturating_mul(u64::try_from(block_size).unwrap_or(u64::MAX))
}

#[inline(always)]
fn with_thread_stats_ready(f: impl FnOnce(&mut ThreadBinStats)) -> bool {
    let ptr = THREAD_STATS_PTR.with(core::cell::Cell::get);
    if !ptr.is_null() {
        // SAFETY: `THREAD_STATS_PTR` is set on init and cleared at the start of
        // `ThreadBinStats::drop` before destruction; `ThreadBinStats` is `!Sync`
        // and all callers (`record_*`, `flush`) are non-re-entrant.
        unsafe { f(&mut *ptr) };
        true
    } else {
        false
    }
}

#[cold]
#[inline(never)]
fn init_thread_stats_ptr() -> *mut ThreadBinStats {
    crate::tls::with_tls_init_guard(|| {
        THREAD_STATS
            .try_with(|stats| {
                let ptr = stats.get();
                let _ = THREAD_STATS_PTR.try_with(|cell| cell.set(ptr));
                ptr
            })
            .ok()
    })
    .flatten()
    .unwrap_or(core::ptr::null_mut())
}

#[cold]
#[inline(never)]
fn record_alloc_cold(class: usize, class_u16: u16, adjusted_bytes: u64) {
    let ptr = init_thread_stats_ptr();
    if !ptr.is_null() {
        // SAFETY: `ptr` is this thread's live `ThreadBinStats` and
        // `record_alloc` does not re-enter `THREAD_STATS`.
        unsafe { (*ptr).record_alloc(class_u16, adjusted_bytes) };
    } else if let Some(entry) = ALLOC_COUNTERS.get(class) {
        // `get`, not `[class]`: the caller already bounds `class`, and a
        // checked index would leave a panic branch on the allocation path.
        entry.alloc_count.fetch_add(1, Ordering::Relaxed);
        entry
            .requested_bytes
            .fetch_add(adjusted_bytes, Ordering::Relaxed);
    }
}

#[cold]
#[inline(never)]
fn record_dealloc_cold(class: usize, class_u16: u16) {
    let ptr = init_thread_stats_ptr();
    if !ptr.is_null() {
        // SAFETY: `ptr` is this thread's live `ThreadBinStats` and
        // `record_dealloc` does not re-enter `THREAD_STATS`.
        unsafe { (*ptr).record_dealloc(class_u16) };
    } else if let Some(entry) = DEALLOC_COUNTERS.get(class) {
        // `get`, not `[class]`: see `record_alloc_cold`.
        entry.dealloc_count.fetch_add(1, Ordering::Relaxed);
    }
}

/// Records one allocation with the explicit adjusted request size.
///
/// Batches both `alloc_count` and `requested_bytes` in TLS so the fast path
/// performs zero global atomic RMWs until the slot flushes or collides.
#[inline(always)]
pub(crate) fn record_alloc_with_size(class: usize, adjusted_size: usize) {
    if !mnemosyne_core::options::load_bin_stats_enabled() {
        return;
    }
    if class < NUM_SIZE_CLASSES
        && let Ok(class_u16) = u16::try_from(class)
    {
        let adjusted_bytes = u64::try_from(adjusted_size).unwrap_or(u64::MAX);
        if !with_thread_stats_ready(|stats| stats.record_alloc(class_u16, adjusted_bytes)) {
            record_alloc_cold(class, class_u16, adjusted_bytes);
        }
    }
}

/// Records one deallocation into `class`.
#[inline(always)]
pub(crate) fn record_dealloc(class: usize) {
    if !mnemosyne_core::options::load_bin_stats_enabled() {
        return;
    }
    if class < NUM_SIZE_CLASSES
        && let Ok(class_u16) = u16::try_from(class)
        && !with_thread_stats_ready(|stats| stats.record_dealloc(class_u16))
    {
        record_dealloc_cold(class, class_u16);
    }
}

#[inline]
pub(super) fn flush_current_thread() {
    let _ = with_thread_stats_ready(ThreadBinStats::flush);
}
