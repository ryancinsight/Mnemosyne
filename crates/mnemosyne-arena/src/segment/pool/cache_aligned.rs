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

/// Cache-line-packed head and advisory count for one segment-pool stack.
///
/// Stack mutation already holds [`CacheAlignedSegmentLock`], so isolating the
/// two fields from each other cannot prevent concurrent head/count writes. The
/// count remains atomic because `len` is an intentionally lock-free advisory
/// read. Keeping both values in one cache line removes one alignment padding
/// block per stack while preserving that synchronization contract.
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
        self.count.load(core::sync::atomic::Ordering::Relaxed)
    }

    #[inline(always)]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes.load(core::sync::atomic::Ordering::Relaxed)
    }
}

/// Cache-line-isolated lock protecting intrusive segment-head lifetimes.
///
/// A tagged pointer prevents stale compare-exchange success, but it cannot keep
/// a removed mapping alive while another thread dereferences an observed head.
/// Pool operations therefore hold this lock from head observation through link
/// access; detach releases it only after the old head is unreachable.
#[repr(align(64))]
pub(crate) struct CacheAlignedSegmentLock {
    held: AtomicBool,
}

impl CacheAlignedSegmentLock {
    /// Pause attempts before yielding the hardware thread. Pool critical
    /// sections contain only a head/link mutation, so 64 attempts cover the
    /// expected handoff without monopolizing a preempted core.
    const SPINS_BEFORE_YIELD: usize = 64;

    /// Acquisition attempts [`Self::try_lock`] makes before giving up.
    ///
    /// Derived from the pause window `lock` uses before it yields, so the two
    /// cannot drift: a holder still in its critical section after one window is
    /// doing more than the head/link mutation the section is sized for, and a
    /// caller that has a non-blocking alternative should take it rather than
    /// keep waiting.
    const TRY_ATTEMPTS: usize = Self::SPINS_BEFORE_YIELD;

    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            held: AtomicBool::new(false),
        }
    }

    /// Acquires the lock within a bounded window, or returns `None`.
    ///
    /// [`Self::lock`] waits for however long the holder needs. A destructor
    /// cannot: blocking there stalls thread teardown behind unrelated pool
    /// traffic, and the standard's rule is that destructors do not block. This
    /// variant caps the attempt so such a caller can fall back to a sink that
    /// needs no lock at all.
    #[inline]
    pub(crate) fn try_lock(&self) -> Option<SegmentLockGuard<'_>> {
        for _ in 0..Self::TRY_ATTEMPTS {
            // Test-and-test-and-set, as in `lock`: reading the line shared
            // before attempting the exchange keeps a busy lock from being
            // hammered with failing read-for-ownership traffic.
            if !self.held.load(Ordering::Relaxed)
                && self
                    .held
                    .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            {
                return Some(SegmentLockGuard { lock: self });
            }
            core::hint::spin_loop();
        }
        None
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
        // Release publishes every protected head/link mutation to the next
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
    pub(crate) fn load(&self, order: core::sync::atomic::Ordering) -> *mut Segment {
        self.value.load(order)
    }

    #[inline(always)]
    pub(crate) fn store(&self, next: *mut Segment, order: core::sync::atomic::Ordering) {
        self.value.store(next, order);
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
    pub(crate) fn swap_null(&self, order: core::sync::atomic::Ordering) -> *mut Segment {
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
