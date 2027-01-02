//! Lock-free shard wake bitmask and cache-padded SPSC signal rings.
//!
//! [`ShardWakeMask`] coalesces per-size-class remote-free notifications (bits
//! `0..NUM_SIZE_CLASSES`) and out-of-band control events ([`WakeEvent`], bits
//! `52..=57`) into a single cache-line-aligned `AtomicU64`.
//!
//! [`CachedSpscSignalRing`] and [`DuplexSignalPair`] provide bounded,
//! power-of-two, single-producer/single-consumer queues whose remote indices are
//! cached locally inside `!Sync` endpoint halves so steady-state operations avoid
//! cross-core cache-line traffic until a boundary is observed.

use crate::constants::NUM_SIZE_CLASSES;
use crate::loom_shim::{AtomicU64, AtomicUsize, Ordering};
use crate::route::SizeClass;
use core::cell::{Cell, UnsafeCell};
use core::mem::MaybeUninit;

/// Bitmask covering every valid small size-class bit in [`ShardWakeMask`] and
/// [`WakeBatch`].
const CLASS_MASK: u64 = (1_u64 << NUM_SIZE_CLASSES) - 1;

const _: () = assert!(
    NUM_SIZE_CLASSES <= 52,
    "NUM_SIZE_CLASSES must leave bits 52..=57 free for WakeEvent"
);

#[cfg(not(mnemosyne_loom))]
const _: () = assert!(
    core::mem::size_of::<ShardWakeMask>() == 64,
    "ShardWakeMask must occupy exactly one 64-byte cache line"
);
#[cfg(not(mnemosyne_loom))]
const _: () = assert!(
    core::mem::align_of::<ShardWakeMask>() == 64,
    "ShardWakeMask must be 64-byte aligned to avoid false sharing"
);

/// Out-of-band control events packed into bits `52..=57` of [`ShardWakeMask`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WakeEvent {
    /// A device synchronization fence has completed and gated frees may advance.
    DeviceFenceReady = 52,
    /// Domain memory pressure has crossed its high-watermark threshold.
    DomainPressureHigh = 53,
    /// Scheduled page decay/reclamation work is due.
    DecayDue = 54,
    /// One or more orphaned segments are available to adopt.
    OrphanAvailable = 55,
    /// Slab/arena credits have been returned to the shard.
    SlabCreditReturned = 56,
    /// An external caller requested a cache flush on the shard.
    ExternalFlushRequested = 57,
}

impl WakeEvent {
    /// Bitmask covering every [`WakeEvent`] flag (bits `52..=57`).
    pub const ALL_MASK: u64 = Self::DeviceFenceReady.bit()
        | Self::DomainPressureHigh.bit()
        | Self::DecayDue.bit()
        | Self::OrphanAvailable.bit()
        | Self::SlabCreditReturned.bit()
        | Self::ExternalFlushRequested.bit();

    /// Single-bit mask corresponding to this event.
    #[must_use]
    #[inline]
    pub const fn bit(self) -> u64 {
        1_u64 << (self as u8)
    }
}

const _: () = assert!(
    (CLASS_MASK & WakeEvent::ALL_MASK) == 0,
    "size-class bits and WakeEvent bits must be disjoint"
);

/// Snapshot of drained size-class and [`WakeEvent`] bits returned by
/// [`ShardWakeMask::take_all`] or [`ShardWakeMask::take_events`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WakeBatch {
    bits: u64,
}

impl WakeBatch {
    /// Returns `true` when neither size-class bits nor event bits are set.
    #[must_use]
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.bits == 0
    }

    /// Returns `true` when `class` is present in this batch.
    #[must_use]
    #[inline]
    pub const fn has_class(self, class: SizeClass) -> bool {
        let idx = class.index();
        idx < NUM_SIZE_CLASSES && (self.bits & (1_u64 << idx)) != 0
    }

    /// Returns `true` when `event` is present in this batch.
    #[must_use]
    #[inline]
    pub const fn has_event(self, event: WakeEvent) -> bool {
        (self.bits & event.bit()) != 0
    }

    /// Returns `true` when any [`WakeEvent`] bit is present in this batch.
    #[must_use]
    #[inline]
    pub const fn has_any_event(self) -> bool {
        (self.bits & WakeEvent::ALL_MASK) != 0
    }

    /// Number of distinct size classes set in this batch.
    #[must_use]
    #[inline]
    pub const fn class_count(self) -> u32 {
        (self.bits & CLASS_MASK).count_ones()
    }

    /// Removes and returns the lowest-indexed pending [`SizeClass`], if any.
    ///
    /// Any [`WakeEvent`] bits in `self` are preserved.
    #[inline]
    pub fn next_class(&mut self) -> Option<SizeClass> {
        let class_bits = self.bits & CLASS_MASK;
        if class_bits == 0 {
            return None;
        }
        let idx = class_bits.trailing_zeros() as usize;
        let remaining_classes = class_bits & (class_bits - 1);
        self.bits = (self.bits & !CLASS_MASK) | remaining_classes;
        SizeClass::from_index(idx)
    }

    /// Returns an iterator over all pending size classes in ascending index
    /// order without mutating `self`.
    #[must_use]
    #[inline]
    pub const fn classes(self) -> WakeClassIter {
        WakeClassIter {
            class_bits: self.bits & CLASS_MASK,
        }
    }
}

/// Ascending-index iterator over the [`SizeClass`] bits in a [`WakeBatch`].
#[derive(Clone, Debug)]
pub struct WakeClassIter {
    class_bits: u64,
}

impl Iterator for WakeClassIter {
    type Item = SizeClass;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.class_bits == 0 {
            return None;
        }
        let idx = self.class_bits.trailing_zeros() as usize;
        self.class_bits &= self.class_bits - 1;
        SizeClass::from_index(idx)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.len();
        (len, Some(len))
    }
}

impl ExactSizeIterator for WakeClassIter {
    #[inline]
    fn len(&self) -> usize {
        self.class_bits.count_ones() as usize
    }
}

/// Cache-line-isolated atomic wake bitmask for one allocator shard.
///
/// Producers publish pending size-class work and [`WakeEvent`] flags with
/// `Release` ordering via [`signal_class`](Self::signal_class) and
/// [`signal_event`](Self::signal_event). The owning shard drains bits with
/// `Acquire` ordering via [`take_all`](Self::take_all),
/// [`take_class`](Self::take_class), or [`take_events`](Self::take_events).
#[cfg_attr(not(mnemosyne_loom), repr(C, align(64)))]
pub struct ShardWakeMask {
    bits: AtomicU64,
}

impl ShardWakeMask {
    /// Creates an empty wake mask.
    #[cfg(not(mnemosyne_loom))]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bits: AtomicU64::new(0),
        }
    }

    /// Loom-build constructor. See the `cfg(not(mnemosyne_loom))` form above.
    #[cfg(mnemosyne_loom)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            bits: AtomicU64::new(0),
        }
    }

    /// Marks `class` pending with `Release` ordering.
    ///
    /// Returns `true` only on the edge transition from `0` to `1` for that
    /// class bit, letting callers avoid redundant wake notifications.
    #[inline]
    pub fn signal_class(&self, class: SizeClass) -> bool {
        let idx = class.index();
        debug_assert!(idx < NUM_SIZE_CLASSES);
        if idx >= NUM_SIZE_CLASSES {
            return false;
        }
        let bit = 1_u64 << idx;
        (self.bits.fetch_or(bit, Ordering::Release) & bit) == 0
    }

    /// Marks `event` pending with `Release` ordering.
    ///
    /// Returns `true` only on the edge transition from `0` to `1` for that
    /// event bit.
    #[inline]
    pub fn signal_event(&self, event: WakeEvent) -> bool {
        let bit = event.bit();
        (self.bits.fetch_or(bit, Ordering::Release) & bit) == 0
    }

    /// Returns `true` if any size-class or event bit appears to be set.
    ///
    /// Uses `Relaxed` ordering as an advisory fast-path check before an
    /// `Acquire` drain.
    #[must_use]
    #[inline]
    pub fn has_pending(&self) -> bool {
        self.bits.load(Ordering::Relaxed) != 0
    }

    /// Atomically swaps the entire mask to zero with `Acquire` ordering and
    /// returns the drained [`WakeBatch`].
    #[must_use]
    #[inline]
    pub fn take_all(&self) -> WakeBatch {
        WakeBatch {
            bits: self.bits.swap(0, Ordering::Acquire),
        }
    }

    /// Atomically clears only `class` with `Acquire` ordering.
    ///
    /// Returns `true` if that class bit was previously set.
    #[must_use]
    #[inline]
    pub fn take_class(&self, class: SizeClass) -> bool {
        let idx = class.index();
        debug_assert!(idx < NUM_SIZE_CLASSES);
        if idx >= NUM_SIZE_CLASSES {
            return false;
        }
        let bit = 1_u64 << idx;
        (self.bits.fetch_and(!bit, Ordering::Acquire) & bit) != 0
    }

    /// Atomically clears only [`WakeEvent`] bits with `Acquire` ordering,
    /// leaving all pending size-class bits intact.
    #[must_use]
    #[inline]
    pub fn take_events(&self) -> WakeBatch {
        self.take_events_matching(WakeEvent::ALL_MASK)
    }

    /// Atomically clears only the [`WakeEvent`] bits present in `event_mask`
    /// with `Acquire` ordering, leaving all size-class bits and unrelated event
    /// bits intact.
    #[must_use]
    #[inline]
    pub fn take_events_matching(&self, event_mask: u64) -> WakeBatch {
        let mask = event_mask & WakeEvent::ALL_MASK;
        if mask == 0 {
            return WakeBatch { bits: 0 };
        }
        WakeBatch {
            bits: self.bits.fetch_and(!mask, Ordering::AcqRel) & mask,
        }
    }
}

impl Default for ShardWakeMask {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

#[cfg_attr(not(mnemosyne_loom), repr(C, align(64)))]
struct CachePaddedUsize(AtomicUsize);

impl CachePaddedUsize {
    #[cfg(not(mnemosyne_loom))]
    const fn new(value: usize) -> Self {
        Self(AtomicUsize::new(value))
    }

    #[cfg(mnemosyne_loom)]
    fn new(value: usize) -> Self {
        Self(AtomicUsize::new(value))
    }
}

#[cfg(not(mnemosyne_loom))]
const _: () = assert!(
    core::mem::size_of::<CachePaddedUsize>() == 64,
    "CachePaddedUsize must occupy exactly one 64-byte cache line"
);
#[cfg(not(mnemosyne_loom))]
const _: () = assert!(
    core::mem::align_of::<CachePaddedUsize>() == 64,
    "CachePaddedUsize must be 64-byte aligned to avoid false sharing"
);

/// Bounded, power-of-two SPSC signal ring with cached remote indices.
///
/// The ring itself exposes no direct `&self` operations; callers borrow it
/// mutably via [`split`](Self::split) to obtain a single [`SignalProducer`] and
/// a single [`SignalConsumer`]. Both halves are `Send` (when `T: Send`) and
/// `!Sync`, statically enforcing single-writer / single-reader ownership.
pub struct CachedSpscSignalRing<T: Copy, const CAP: usize> {
    head: CachePaddedUsize,
    tail: CachePaddedUsize,
    slots: [UnsafeCell<MaybeUninit<T>>; CAP],
}

impl<T: Copy, const CAP: usize> CachedSpscSignalRing<T, CAP> {
    /// Creates an empty ring buffer.
    ///
    /// Fails to compile unless `CAP` is a power of two greater than or equal
    /// to `2`.
    #[cfg(not(mnemosyne_loom))]
    #[must_use]
    pub const fn new() -> Self {
        const {
            assert!(
                CAP >= 2 && CAP.is_power_of_two(),
                "CachedSpscSignalRing capacity must be a power of two >= 2"
            );
        }
        Self {
            head: CachePaddedUsize::new(0),
            tail: CachePaddedUsize::new(0),
            slots: [const { UnsafeCell::new(MaybeUninit::uninit()) }; CAP],
        }
    }

    /// Loom-build constructor. See the `cfg(not(mnemosyne_loom))` form above.
    #[cfg(mnemosyne_loom)]
    #[must_use]
    pub fn new() -> Self {
        const {
            assert!(
                CAP >= 2 && CAP.is_power_of_two(),
                "CachedSpscSignalRing capacity must be a power of two >= 2"
            );
        }
        Self {
            head: CachePaddedUsize::new(0),
            tail: CachePaddedUsize::new(0),
            slots: [const { UnsafeCell::new(MaybeUninit::uninit()) }; CAP],
        }
    }

    /// Splits the ring into its unique producer and consumer endpoints,
    /// seeding each half's cached remote index from the current state.
    ///
    /// Unread items queued before a previous pair of endpoints was dropped are
    /// preserved across re-splits.
    #[must_use]
    pub fn split(&mut self) -> (SignalProducer<'_, T, CAP>, SignalConsumer<'_, T, CAP>) {
        const {
            assert!(
                CAP >= 2 && CAP.is_power_of_two(),
                "CachedSpscSignalRing capacity must be a power of two >= 2"
            );
        }
        // `Relaxed` works on both `core` and `loom` atomics; `&mut self`
        // guarantees no concurrent access while splitting.
        let head = self.head.0.load(Ordering::Relaxed);
        let tail = self.tail.0.load(Ordering::Relaxed);
        let ring: &Self = self;
        (
            SignalProducer {
                ring,
                cached_tail: Cell::new(tail),
            },
            SignalConsumer {
                ring,
                cached_head: Cell::new(head),
            },
        )
    }
}

impl<T: Copy, const CAP: usize> Default for CachedSpscSignalRing<T, CAP> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

// SAFETY: `CachedSpscSignalRing` exposes no `&self` accessors. Concurrent
// mutation and reads occur solely through the single `(SignalProducer,
// SignalConsumer)` pair returned by `split(&mut self)`, which coordinates slot
// ownership via `Release`/`Acquire` on `head` and `tail`. `T: Send` permits
// transferring values from producer thread to consumer thread.
unsafe impl<T: Copy + Send, const CAP: usize> Sync for CachedSpscSignalRing<T, CAP> {}

/// Single-producer half of a [`CachedSpscSignalRing`].
///
/// This type is `!Sync` because it caches the last observed consumer index in a
/// [`Cell`].
///
/// ```compile_fail
/// use mnemosyne_core::sync::SignalProducer;
///
/// fn assert_sync<T: Sync>() {}
/// fn check<'a>() {
///     assert_sync::<SignalProducer<'a, u64, 4>>();
/// }
/// ```
pub struct SignalProducer<'a, T: Copy, const CAP: usize> {
    ring: &'a CachedSpscSignalRing<T, CAP>,
    cached_tail: Cell<usize>,
}

// SAFETY: Only one `SignalProducer` exists for a given ring borrow, and it is
// `!Sync`, so ownership of the producer half may move between threads as long
// as `T: Send`.
unsafe impl<T: Copy + Send, const CAP: usize> Send for SignalProducer<'_, T, CAP> {}

impl<T: Copy, const CAP: usize> SignalProducer<'_, T, CAP> {
    /// Attempts to enqueue `value` without blocking.
    ///
    /// Refreshes the cached consumer index once with `Acquire` ordering when
    /// the ring appears full.
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` when all `CAP` slots are currently occupied by
    /// unread items.
    #[inline]
    pub fn try_push(&self, value: T) -> Result<(), T> {
        let head = self.ring.head.0.load(Ordering::Relaxed);
        let mut tail = self.cached_tail.get();
        if head.wrapping_sub(tail) == CAP {
            tail = self.ring.tail.0.load(Ordering::Acquire);
            self.cached_tail.set(tail);
            if head.wrapping_sub(tail) == CAP {
                return Err(value);
            }
        }
        let slot = head & (CAP - 1);
        // SAFETY: `head` is owned exclusively by this `!Sync` producer, and
        // `head.wrapping_sub(tail) < CAP` proves `slot` holds no unread item.
        // Any prior consumer read of `slot` happened-before the consumer's
        // `Release` store to `tail` observed by our `Acquire` load (or before
        // `split(&mut self)`). `CAP` is a power of two >= 2, so `slot < CAP`.
        unsafe {
            (*self.ring.slots.get_unchecked(slot).get()).write(value);
        }
        self.ring
            .head
            .0
            .store(head.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    /// Returns `true` if the ring is full after refreshing the cached consumer
    /// index if needed.
    #[must_use]
    #[inline]
    pub fn is_full(&self) -> bool {
        let head = self.ring.head.0.load(Ordering::Relaxed);
        let mut tail = self.cached_tail.get();
        if head.wrapping_sub(tail) == CAP {
            tail = self.ring.tail.0.load(Ordering::Acquire);
            self.cached_tail.set(tail);
        }
        head.wrapping_sub(tail) == CAP
    }
}

/// Single-consumer half of a [`CachedSpscSignalRing`].
///
/// This type is `!Sync` because it caches the last observed producer index in a
/// [`Cell`].
///
/// ```compile_fail
/// use mnemosyne_core::sync::SignalConsumer;
///
/// fn assert_sync<T: Sync>() {}
/// fn check<'a>() {
///     assert_sync::<SignalConsumer<'a, u64, 4>>();
/// }
/// ```
pub struct SignalConsumer<'a, T: Copy, const CAP: usize> {
    ring: &'a CachedSpscSignalRing<T, CAP>,
    cached_head: Cell<usize>,
}

// SAFETY: Only one `SignalConsumer` exists for a given ring borrow, and it is
// `!Sync`, so ownership of the consumer half may move between threads as long
// as `T: Send`.
unsafe impl<T: Copy + Send, const CAP: usize> Send for SignalConsumer<'_, T, CAP> {}

impl<T: Copy, const CAP: usize> SignalConsumer<'_, T, CAP> {
    /// Attempts to dequeue the next item in FIFO order without blocking.
    ///
    /// Refreshes the cached producer index once with `Acquire` ordering when
    /// the ring appears empty.
    #[must_use]
    #[inline]
    pub fn try_pop(&self) -> Option<T> {
        let tail = self.ring.tail.0.load(Ordering::Relaxed);
        let mut head = self.cached_head.get();
        if head == tail {
            head = self.ring.head.0.load(Ordering::Acquire);
            self.cached_head.set(head);
            if head == tail {
                return None;
            }
        }
        let slot = tail & (CAP - 1);
        // SAFETY: `tail` is owned exclusively by this `!Sync` consumer, and
        // `head != tail` proves `slot` holds an initialized `T` published by
        // the producer's `Release` store to `head` (synchronized-with our
        // `Acquire` load or prior to `split(&mut self)`). `T: Copy`, so reading
        // cannot cause a double-drop. `CAP` is a power of two >= 2, so
        // `slot < CAP`.
        let value = unsafe { (*self.ring.slots.get_unchecked(slot).get()).assume_init_read() };
        self.ring
            .tail
            .0
            .store(tail.wrapping_add(1), Ordering::Release);
        Some(value)
    }

    /// Returns `true` if the ring is empty after refreshing the cached producer
    /// index if needed.
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        let tail = self.ring.tail.0.load(Ordering::Relaxed);
        let mut head = self.cached_head.get();
        if head == tail {
            head = self.ring.head.0.load(Ordering::Acquire);
            self.cached_head.set(head);
        }
        head == tail
    }
}

/// Bidirectional pair of [`CachedSpscSignalRing`]s for point-to-point
/// signaling.
pub struct DuplexSignalPair<Fwd: Copy, Rev: Copy, const CAP: usize> {
    forward: CachedSpscSignalRing<Fwd, CAP>,
    reverse: CachedSpscSignalRing<Rev, CAP>,
}

impl<Fwd: Copy, Rev: Copy, const CAP: usize> DuplexSignalPair<Fwd, Rev, CAP> {
    /// Creates an empty bidirectional signal pair.
    ///
    /// Fails to compile unless `CAP` is a power of two greater than or equal
    /// to `2`.
    #[cfg(not(mnemosyne_loom))]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            forward: CachedSpscSignalRing::new(),
            reverse: CachedSpscSignalRing::new(),
        }
    }

    /// Loom-build constructor. See the `cfg(not(mnemosyne_loom))` form above.
    #[cfg(mnemosyne_loom)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            forward: CachedSpscSignalRing::new(),
            reverse: CachedSpscSignalRing::new(),
        }
    }

    /// Splits the pair into two complementary [`DuplexEndpoint`]s: the first
    /// sends `Fwd` and receives `Rev`, and the second sends `Rev` and receives
    /// `Fwd`.
    #[must_use]
    pub fn split(
        &mut self,
    ) -> (
        DuplexEndpoint<'_, Fwd, Rev, CAP>,
        DuplexEndpoint<'_, Rev, Fwd, CAP>,
    ) {
        let (fwd_tx, fwd_rx) = self.forward.split();
        let (rev_tx, rev_rx) = self.reverse.split();
        (
            DuplexEndpoint {
                tx: fwd_tx,
                rx: rev_rx,
            },
            DuplexEndpoint {
                tx: rev_tx,
                rx: fwd_rx,
            },
        )
    }
}

impl<Fwd: Copy, Rev: Copy, const CAP: usize> Default for DuplexSignalPair<Fwd, Rev, CAP> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// One end of a [`DuplexSignalPair`], sending `Tx` and receiving `Rx`.
///
/// This type is `!Sync` because both underlying ring halves cache remote
/// indices in [`Cell`].
///
/// ```compile_fail
/// use mnemosyne_core::sync::DuplexEndpoint;
///
/// fn assert_sync<T: Sync>() {}
/// fn check<'a>() {
///     assert_sync::<DuplexEndpoint<'a, u64, u64, 4>>();
/// }
/// ```
pub struct DuplexEndpoint<'a, Tx: Copy, Rx: Copy, const CAP: usize> {
    tx: SignalProducer<'a, Tx, CAP>,
    rx: SignalConsumer<'a, Rx, CAP>,
}

impl<Tx: Copy, Rx: Copy, const CAP: usize> DuplexEndpoint<'_, Tx, Rx, CAP> {
    /// Attempts to send `msg` to the peer endpoint without blocking.
    ///
    /// # Errors
    ///
    /// Returns `Err(msg)` when the outbound ring is currently full.
    #[inline]
    pub fn try_send(&self, msg: Tx) -> Result<(), Tx> {
        self.tx.try_push(msg)
    }

    /// Attempts to receive the next message sent by the peer endpoint.
    #[must_use]
    #[inline]
    pub fn try_recv(&self) -> Option<Rx> {
        self.rx.try_pop()
    }

    /// Returns `true` if the outbound ring is currently full.
    #[must_use]
    #[inline]
    pub fn is_tx_full(&self) -> bool {
        self.tx.is_full()
    }

    /// Returns `true` if the inbound ring is currently empty.
    #[must_use]
    #[inline]
    pub fn is_rx_empty(&self) -> bool {
        self.rx.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{CachedSpscSignalRing, DuplexSignalPair, ShardWakeMask, WakeEvent};
    use crate::constants::NUM_SIZE_CLASSES;
    use crate::route::SizeClass;
    use alloc::vec::Vec;

    fn class(index: usize) -> SizeClass {
        SizeClass::from_index(index).expect("size class index in range")
    }

    #[test]
    fn edge_triggered_signals_report_only_zero_to_one_transitions() {
        let mask = ShardWakeMask::new();
        assert!(!mask.has_pending());

        let c0 = class(0);
        let clast = class(NUM_SIZE_CLASSES - 1);
        assert!(mask.signal_class(c0));
        assert!(!mask.signal_class(c0));
        assert!(mask.signal_class(clast));
        assert!(!mask.signal_class(clast));
        assert!(mask.has_pending());

        assert!(mask.signal_event(WakeEvent::DeviceFenceReady));
        assert!(!mask.signal_event(WakeEvent::DeviceFenceReady));
        assert!(mask.signal_event(WakeEvent::ExternalFlushRequested));
        assert!(!mask.signal_event(WakeEvent::ExternalFlushRequested));

        let drained = mask.take_all();
        assert!(drained.has_class(c0));
        assert!(drained.has_class(clast));
        assert!(drained.has_event(WakeEvent::DeviceFenceReady));
        assert!(drained.has_event(WakeEvent::ExternalFlushRequested));
        assert!(!mask.has_pending());

        // Re-signaling after drain observes the rising edge again.
        assert!(mask.signal_class(c0));
        assert!(mask.signal_event(WakeEvent::DeviceFenceReady));
    }

    #[test]
    fn wake_batch_iteration_order_and_counts_match_set_bits() {
        let mask = ShardWakeMask::new();
        let indices = [0_usize, 3, 17, 51];
        for &idx in indices.iter().rev() {
            let _ = mask.signal_class(class(idx));
        }
        let _ = mask.signal_event(WakeEvent::DecayDue);
        let _ = mask.signal_event(WakeEvent::SlabCreditReturned);

        let batch = mask.take_all();
        assert!(!batch.is_empty());
        assert_eq!(batch.class_count(), 4);
        assert!(batch.has_any_event());
        assert!(batch.has_event(WakeEvent::DecayDue));
        assert!(batch.has_event(WakeEvent::SlabCreditReturned));
        assert!(!batch.has_event(WakeEvent::OrphanAvailable));
        assert!(batch.has_class(class(17)));
        assert!(!batch.has_class(class(18)));

        let mut iter = batch.classes();
        assert_eq!(iter.len(), 4);
        assert_eq!(iter.size_hint(), (4, Some(4)));
        let collected: Vec<usize> = iter.by_ref().map(SizeClass::index).collect();
        assert_eq!(collected, indices);
        assert_eq!(iter.len(), 0);
        assert_eq!(iter.size_hint(), (0, Some(0)));

        let mut draining = batch;
        let mut popped = Vec::new();
        while let Some(c) = draining.next_class() {
            popped.push(c.index());
        }
        assert_eq!(popped, indices);
        assert_eq!(draining.class_count(), 0);
        // Event bits survive draining every class bit.
        assert!(draining.has_any_event());
        assert!(draining.has_event(WakeEvent::DecayDue));
        assert!(draining.has_event(WakeEvent::SlabCreditReturned));
        assert!(!draining.is_empty());
    }

    #[test]
    fn take_events_and_take_class_preserve_unrelated_bits() {
        let mask = ShardWakeMask::new();
        let c1 = class(1);
        let c5 = class(5);
        let _ = mask.signal_class(c1);
        let _ = mask.signal_class(c5);
        let _ = mask.signal_event(WakeEvent::DomainPressureHigh);
        let _ = mask.signal_event(WakeEvent::OrphanAvailable);

        let events = mask.take_events();
        assert!(events.has_any_event());
        assert!(events.has_event(WakeEvent::DomainPressureHigh));
        assert!(events.has_event(WakeEvent::OrphanAvailable));
        assert_eq!(events.class_count(), 0);
        assert!(mask.take_events().is_empty());

        assert!(mask.take_class(c1));
        assert!(!mask.take_class(c1));

        let remaining = mask.take_all();
        assert!(!remaining.has_any_event());
        assert!(!remaining.has_class(c1));
        assert!(remaining.has_class(c5));
        assert_eq!(remaining.class_count(), 1);
        assert!(mask.take_all().is_empty());
    }

    #[test]
    fn spsc_ring_handles_full_empty_wraparound_and_resplit() {
        let mut ring = CachedSpscSignalRing::<u64, 4>::new();
        {
            let (producer, consumer) = ring.split();
            assert!(consumer.is_empty());
            assert_eq!(consumer.try_pop(), None);
            assert!(!producer.is_full());

            for i in 0_u64..4 {
                assert_eq!(producer.try_push(i), Ok(()));
            }
            assert!(producer.is_full());
            assert_eq!(producer.try_push(99), Err(99));
            assert!(!consumer.is_empty());

            // Multi-lap wraparound (50 items through CAP = 4).
            for i in 4_u64..54 {
                assert_eq!(consumer.try_pop(), Some(i - 4));
                assert_eq!(producer.try_push(i), Ok(()));
            }
            for i in 50_u64..54 {
                assert_eq!(consumer.try_pop(), Some(i));
            }
            assert!(consumer.is_empty());
            assert_eq!(consumer.try_pop(), None);

            // Leave two unread items queued across a re-split.
            assert_eq!(producer.try_push(700), Ok(()));
            assert_eq!(producer.try_push(701), Ok(()));
        }

        let (producer, consumer) = ring.split();
        assert!(!consumer.is_empty());
        assert_eq!(producer.try_push(702), Ok(()));
        assert_eq!(consumer.try_pop(), Some(700));
        assert_eq!(consumer.try_pop(), Some(701));
        assert_eq!(consumer.try_pop(), Some(702));
        assert_eq!(consumer.try_pop(), None);
    }

    #[test]
    fn duplex_pair_ping_pong_single_threaded() {
        let mut pair = DuplexSignalPair::<u32, u64, 4>::new();
        let (left, right) = pair.split();

        assert!(left.is_rx_empty());
        assert!(right.is_rx_empty());
        assert!(!left.is_tx_full());
        assert!(!right.is_tx_full());

        for step in 0_u32..16 {
            assert_eq!(left.try_send(step), Ok(()));
            let received = right.try_recv().expect("right receives ping");
            assert_eq!(received, step);
            assert_eq!(right.try_send(u64::from(received) * 10), Ok(()));
            assert_eq!(left.try_recv(), Some(u64::from(step) * 10));
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn duplex_pair_ping_pong_across_threads() {
        const COUNT: u64 = 64;

        let mut pair = DuplexSignalPair::<u64, u64, 4>::new();
        let (left, right) = pair.split();

        std::thread::scope(|scope| {
            let responder = scope.spawn(move || {
                for expected in 1_u64..=COUNT {
                    let msg = loop {
                        if let Some(value) = right.try_recv() {
                            break value;
                        }
                        core::hint::spin_loop();
                    };
                    assert_eq!(msg, expected);
                    let mut reply = expected.wrapping_mul(3);
                    while let Err(returned) = right.try_send(reply) {
                        reply = returned;
                        core::hint::spin_loop();
                    }
                }
            });

            for seq in 1_u64..=COUNT {
                let mut outbound = seq;
                while let Err(returned) = left.try_send(outbound) {
                    outbound = returned;
                    core::hint::spin_loop();
                }
                let reply = loop {
                    if let Some(value) = left.try_recv() {
                        break value;
                    }
                    core::hint::spin_loop();
                };
                assert_eq!(reply, seq.wrapping_mul(3));
            }

            responder.join().expect("responder thread panicked");
        });
    }

    #[test]
    fn take_events_matching_preserves_classes_and_other_events() {
        let mask = ShardWakeMask::new();
        let c0 = SizeClass::from_index(0).expect("class 0 exists");
        let c3 = SizeClass::from_index(3).expect("class 3 exists");

        assert!(mask.signal_class(c0));
        assert!(mask.signal_class(c3));
        assert!(mask.signal_event(WakeEvent::DeviceFenceReady));
        assert!(mask.signal_event(WakeEvent::DecayDue));
        assert!(mask.signal_event(WakeEvent::OrphanAvailable));

        let empty = mask.take_events_matching(0);
        assert!(empty.is_empty());

        let maint_mask = WakeEvent::DecayDue.bit() | WakeEvent::OrphanAvailable.bit();
        let drained = mask.take_events_matching(maint_mask);
        assert!(drained.has_event(WakeEvent::DecayDue));
        assert!(drained.has_event(WakeEvent::OrphanAvailable));
        assert!(!drained.has_event(WakeEvent::DeviceFenceReady));
        assert_eq!(drained.class_count(), 0);

        let rest = mask.take_all();
        assert!(rest.has_event(WakeEvent::DeviceFenceReady));
        assert!(!rest.has_event(WakeEvent::DecayDue));
        assert!(!rest.has_event(WakeEvent::OrphanAvailable));
        assert!(rest.has_class(c0));
        assert!(rest.has_class(c3));
    }
}
