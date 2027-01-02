use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use mnemosyne_core::sync::PackedTaggedPtr;
use mnemosyne_core::types::Segment;

/// Tagged atomic segment head used by segment-pool stacks.
///
/// On 64-bit targets this packs the segment address into the low 48 bits and a
/// wrapping mutation tag into the high bits. The tag changes on every successful
/// push/pop CAS, preventing stale-head ABA from installing an obsolete
/// `next_free_segment` link.
#[repr(transparent)]
pub(crate) struct TaggedHead {
    value: AtomicPtr<Segment>,
}

/// Cache-line-packed head and advisory counts for one segment-pool stack.
///
/// The count and byte fields are updated atomically with `SeqCst` ordering
/// before publishing a new head and decremented after detachment, so lock-free
/// pushes/pops and locked `take_all` reclamation never underflow.
#[repr(C, align(64))]
pub(crate) struct TaggedStackState {
    pub(crate) head: TaggedHead,
    pub(crate) count: AtomicUsize,
    pub(crate) bytes: AtomicUsize,
}

const _: () = assert!(core::mem::size_of::<TaggedStackState>() == 64);

impl TaggedStackState {
    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            head: TaggedHead::new(),
            count: AtomicUsize::new(0),
            bytes: AtomicUsize::new(0),
        }
    }

    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }

    #[inline(always)]
    pub(crate) fn len_seqcst(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    #[inline(always)]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }
}

/// Cache-line-isolated 2-epoch quiescent reclamation state.
///
/// Readers pin one of the two epoch counters before observing `head` and
/// reading `(*node).next_free_segment`, releasing the pin before returning or
/// waiting. Reclaimers (`take_all*`, and contended `pop*` when another reader
/// is active) hold `reclaim_lock`, flip `epoch`, and wait for readers in the
/// old epoch to drain so no detached node is reused or unmapped while still
/// dereferenceable by a concurrent popper.
#[repr(C, align(64))]
pub(crate) struct ReclaimEpochState {
    epoch: AtomicUsize,
    readers: [AtomicUsize; 2],
}

const _: () = assert!(core::mem::size_of::<ReclaimEpochState>() == 64);

impl ReclaimEpochState {
    const SPINS_BEFORE_YIELD: usize = 64;

    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            epoch: AtomicUsize::new(0),
            readers: [AtomicUsize::new(0), AtomicUsize::new(0)],
        }
    }

    #[inline]
    pub(crate) fn pin_reader(&self) -> ReaderPinGuard<'_> {
        loop {
            let slot = self.epoch.load(Ordering::Acquire) & 1;
            self.readers[slot].fetch_add(1, Ordering::SeqCst);
            if (self.epoch.load(Ordering::SeqCst) & 1) == slot {
                return ReaderPinGuard {
                    reclaim: self,
                    slot,
                };
            }
            self.readers[slot].fetch_sub(1, Ordering::Release);
            core::hint::spin_loop();
        }
    }

    #[inline(always)]
    pub(crate) fn has_active_readers(&self) -> bool {
        self.readers[0].load(Ordering::SeqCst) != 0 || self.readers[1].load(Ordering::SeqCst) != 0
    }

    /// Waits for every reader that could have entered before the caller's
    /// `SeqCst` head detachment to drop its [`ReaderPinGuard`].
    ///
    /// Caller must hold the owning stack's `reclaim_lock` and must NOT hold a
    /// [`ReaderPinGuard`] on this state.
    #[inline]
    pub(crate) fn quiesce_locked(&self) {
        let first = self.epoch.load(Ordering::Relaxed) & 1;
        let second = first ^ 1;
        self.epoch.store(second, Ordering::SeqCst);
        Self::wait_zero(&self.readers[first]);
        if self.readers[second].load(Ordering::SeqCst) != 0 {
            self.epoch.store(first, Ordering::SeqCst);
            Self::wait_zero(&self.readers[second]);
        }
    }

    #[inline]
    fn wait_zero(counter: &AtomicUsize) {
        let mut spins = 0usize;
        while counter.load(Ordering::SeqCst) != 0 {
            core::hint::spin_loop();
            spins += 1;
            if spins == Self::SPINS_BEFORE_YIELD {
                #[cfg(any(feature = "std", test))]
                std::thread::yield_now();
                spins = 0;
            }
        }
    }

    /// Resets reader counts in a forked child process (single-threaded after
    /// `fork()`, async-signal-safe atomic stores only).
    #[inline(always)]
    pub(crate) fn reset_for_fork_child(&self) {
        self.readers[0].store(0, Ordering::Release);
        self.readers[1].store(0, Ordering::Release);
    }
}

/// RAII guard pinning one reader slot in [`ReclaimEpochState`].
pub(crate) struct ReaderPinGuard<'a> {
    reclaim: &'a ReclaimEpochState,
    slot: usize,
}

impl Drop for ReaderPinGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.reclaim.readers[self.slot].fetch_sub(1, Ordering::Release);
    }
}

/// Cache-line-isolated lock serializing reclamation (`take_all*`, contended
/// quiescent waits, and `pthread_atfork` preparation).
#[repr(align(64))]
pub(crate) struct CacheAlignedSegmentLock {
    held: AtomicBool,
}

impl CacheAlignedSegmentLock {
    /// Pause attempts before yielding the hardware thread.
    const SPINS_BEFORE_YIELD: usize = 64;

    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            held: AtomicBool::new(false),
        }
    }

    #[inline]
    pub(crate) fn lock(&self) -> SegmentLockGuard<'_> {
        let mut spins = 0usize;
        loop {
            if self
                .held
                .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return SegmentLockGuard { lock: self };
            }
            while self.held.load(Ordering::Relaxed) {
                core::hint::spin_loop();
                spins += 1;
                if spins == Self::SPINS_BEFORE_YIELD {
                    // An allocator-internal lock cannot park through an
                    // allocation-backed primitive without risking recursion.
                    // Hosted builds yield after the bounded pause window;
                    // pure no_std targets restart the bounded hardware-pause
                    // window because no scheduler contract exists there.
                    #[cfg(any(feature = "std", test))]
                    std::thread::yield_now();
                    spins = 0;
                }
            }
        }
    }

    /// Acquires the lock without returning a guard, for `pthread_atfork`
    /// prepare handlers. Must be paired with [`Self::unlock_raw`].
    #[inline]
    pub(crate) fn lock_raw(&self) {
        let guard = self.lock();
        core::mem::forget(guard);
    }

    /// Releases a lock acquired via [`Self::lock_raw`].
    ///
    /// # Safety
    ///
    /// The caller must hold this lock (from `lock_raw` in the parent or across
    /// `fork` in the child).
    #[inline(always)]
    pub(crate) unsafe fn unlock_raw(&self) {
        self.held.store(false, Ordering::Release);
    }
}

/// RAII release for [`CacheAlignedSegmentLock`].
pub(crate) struct SegmentLockGuard<'a> {
    lock: &'a CacheAlignedSegmentLock,
}

impl Drop for SegmentLockGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        // Release publishes every protected reclamation update to the next
        // successful Acquire lock operation.
        self.lock.held.store(false, Ordering::Release);
    }
}

impl TaggedHead {
    /// Creates a new empty head: the null pointer packed with tag 0.
    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            value: AtomicPtr::new(core::ptr::null_mut()),
        }
    }

    #[inline(always)]
    pub(crate) fn load(&self, order: Ordering) -> *mut Segment {
        self.value.load(order)
    }

    #[inline(always)]
    pub(crate) fn compare_exchange_weak(
        &self,
        current: *mut Segment,
        new: *mut Segment,
        success: Ordering,
        failure: Ordering,
    ) -> Result<*mut Segment, *mut Segment> {
        self.value
            .compare_exchange_weak(current, new, success, failure)
    }

    #[inline(always)]
    pub(crate) fn ptr(state: *mut Segment) -> *mut Segment {
        PackedTaggedPtr::<Segment>::ptr(state)
    }

    #[inline(always)]
    pub(crate) fn tagged_successor(ptr: *mut Segment, current: *mut Segment) -> *mut Segment {
        if let Err(reason) = PackedTaggedPtr::<Segment>::checked_pack(ptr) {
            // One policy with the free-list head: an address that cannot be
            // packed routes to the shared corruption sink (abort under `std`,
            // panic otherwise) instead of the former hand-rolled
            // abort-vs-`panic!` split.
            mnemosyne_core::abort::abort_on_corruption(reason);
        }
        PackedTaggedPtr::<Segment>::tagged_successor(ptr, current)
    }

    #[inline(always)]
    pub(crate) fn swap_null(&self, order: Ordering) -> *mut Segment {
        self.value.swap(core::ptr::null_mut(), order)
    }
}

/// Cache-line aligned atomic counter used by segment-pool metadata.
#[repr(align(64))]
pub(crate) struct CacheAlignedAtomicUsize {
    pub(crate) value: AtomicUsize,
}

impl CacheAlignedAtomicUsize {
    #[inline(always)]
    pub(crate) const fn new(val: usize) -> Self {
        Self {
            value: AtomicUsize::new(val),
        }
    }
}

const _: () =
    assert!(core::mem::size_of::<TaggedHead>() == core::mem::size_of::<AtomicPtr<Segment>>());
const _: () =
    assert!(core::mem::size_of::<TaggedStackState>() == core::mem::align_of::<TaggedStackState>());
