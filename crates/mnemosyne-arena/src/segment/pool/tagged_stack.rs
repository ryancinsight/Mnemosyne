//! Lock-free intrusive stack of [`Segment`]s with 2-epoch quiescent
//! reclamation and exact pre-added counts/bytes — the single authoritative
//! implementation shared by the huge-allocation cache ([`super::huge_pool`])
//! and the segment pool ([`super::list`]).
//!
//! Push operations never acquire a lock and never dereference existing stack
//! nodes. Pop operations pin a 2-epoch reader slot around head observation and
//! successor reads, then run the quiescent wait only if another reader is
//! concurrently active. Reclamation sweeps (`take_all*`) hold `reclaim_lock`,
//! swap `head` to null with `SeqCst`, wait for active readers in prior epochs
//! to finish, and subtract the exact walked length/bytes.

#[cfg(test)]
use super::cache_aligned::ReaderPinGuard;
use super::cache_aligned::{
    CacheAlignedSegmentLock, ReclaimEpochState, TaggedHead, TaggedStackState,
};
use super::huge_pool::GlobalHugePool;
use core::sync::atomic::Ordering;
use mnemosyne_core::types::Segment;

/// A lock-free reclamation-safe stack of `Segment`s linked through
/// `next_free_segment`, with atomic length and byte counters.
pub(crate) struct TaggedSegmentStack {
    /// Serializes reclamation (`take_all*`, contended quiescent waits, and
    /// `pthread_atfork` preparation). Never acquired by push paths or
    /// uncontended pop paths.
    reclaim_lock: CacheAlignedSegmentLock,
    /// Two-epoch reader pin state keeping popped/detached mappings alive until
    /// every concurrent head observer finishes reading `next_free_segment`.
    reclaim: ReclaimEpochState,
    /// Tagged head, count, and byte totals packed into one cache line.
    state: TaggedStackState,
}

const _: () = assert!(
    core::mem::size_of::<TaggedSegmentStack>()
        == core::mem::size_of::<CacheAlignedSegmentLock>()
            + core::mem::size_of::<ReclaimEpochState>()
            + core::mem::size_of::<TaggedStackState>()
);

impl TaggedSegmentStack {
    /// Creates a new empty stack.
    pub(crate) const fn new() -> Self {
        Self {
            reclaim_lock: CacheAlignedSegmentLock::new(),
            reclaim: ReclaimEpochState::new(),
            state: TaggedStackState::new(),
        }
    }

    /// Advisory number of segments currently on the stack (`Relaxed` load).
    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.state.len()
    }

    /// Sequentially consistent snapshot of the segment count, used to re-check
    /// emptiness after clearing a pool non-empty bit.
    #[inline(always)]
    pub(crate) fn len_seqcst(&self) -> usize {
        self.state.len_seqcst()
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn pin_reader(&self) -> ReaderPinGuard<'_> {
        self.reclaim.pin_reader()
    }

    /// Lock-free CAS splice of a pre-linked chain onto `head`.
    ///
    /// # Safety
    ///
    /// `head` and `tail` must satisfy [`Self::push_chain`]'s contract, and the
    /// caller must have already pre-added `len` (and `bytes`, when tracked).
    #[inline]
    unsafe fn cas_splice(&self, head: *mut Segment, tail: *mut Segment) {
        debug_assert!(!head.is_null() && !tail.is_null());
        let mut current = self.state.head.load(Ordering::Relaxed);
        loop {
            let current_ptr = TaggedHead::ptr(current);
            // SAFETY: caller exclusively owns `head..=tail` until the CAS
            // below succeeds and publishes the chain.
            unsafe {
                (*tail)
                    .next_free_segment
                    .store(current_ptr, Ordering::Relaxed);
            }
            let next = TaggedHead::tagged_successor(head, current);
            match self.state.head.compare_exchange_weak(
                current,
                next,
                Ordering::SeqCst,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }

    /// Pushes `segment` onto the stack and increments the count.
    ///
    /// # Safety
    ///
    /// `segment` must be a valid, initialized, exclusively-owned `Segment`;
    /// ownership transfers to the stack.
    #[inline]
    pub(crate) unsafe fn push(&self, segment: *mut Segment) {
        // SAFETY: a lone segment is a one-node chain (head == tail, len == 1).
        unsafe { self.push_chain_with(segment, segment, 1, || {}) }
    }

    /// [`Self::push`] invoking `on_non_empty` when the push transitions the
    /// pre-added count from `0` to `>= 1`.
    ///
    /// # Safety
    ///
    /// As [`Self::push`]; `on_non_empty` must not re-enter this stack.
    #[inline]
    pub(crate) unsafe fn push_with(&self, segment: *mut Segment, on_non_empty: impl FnOnce()) {
        // SAFETY: a lone segment is a one-node chain (head == tail, len == 1).
        unsafe { self.push_chain_with(segment, segment, 1, on_non_empty) }
    }

    /// Lock-free push retained for test compatibility (always returns `true`).
    ///
    /// # Safety
    ///
    /// As [`Self::push`].
    #[cfg(test)]
    #[inline]
    pub(crate) unsafe fn try_push(&self, segment: *mut Segment) -> bool {
        // SAFETY: forwarded — lock-free push never blocks on `reclaim_lock`.
        unsafe { self.try_push_chain_with(segment, segment, 1, || {}) }
    }

    /// Lock-free [`Self::try_push`] invoking `on_non_empty` on `0 -> >= 1`.
    ///
    /// # Safety
    ///
    /// As [`Self::try_push`]; `on_non_empty` must not re-enter this stack.
    #[inline]
    pub(crate) unsafe fn try_push_with(
        &self,
        segment: *mut Segment,
        on_non_empty: impl FnOnce(),
    ) -> bool {
        // SAFETY: forwarded — lock-free push never blocks on `reclaim_lock`.
        unsafe { self.try_push_chain_with(segment, segment, 1, on_non_empty) }
    }

    /// Pushes a pre-linked chain of `len` segments in a single tagged CAS and
    /// pre-adds `len` to the count.
    ///
    /// # Safety
    ///
    /// `head` and `tail` must be non-null, exclusively-owned `Segment`s linked
    /// through `next_free_segment` such that `tail` is reached from `head` in
    /// exactly `len - 1` hops (`len >= 1`); no other thread may reach any chain
    /// node. Ownership of every chain node transfers to the stack.
    #[inline]
    pub(crate) unsafe fn push_chain(&self, head: *mut Segment, tail: *mut Segment, len: usize) {
        // SAFETY: forwarded contract.
        unsafe { self.push_chain_with(head, tail, len, || {}) };
    }

    /// [`Self::push_chain`] invoking `on_non_empty` when the pre-added count
    /// transitions from `0` to `>= 1`.
    ///
    /// # Safety
    ///
    /// As [`Self::push_chain`]; `on_non_empty` must not re-enter this stack.
    #[inline]
    pub(crate) unsafe fn push_chain_with(
        &self,
        head: *mut Segment,
        tail: *mut Segment,
        len: usize,
        on_non_empty: impl FnOnce(),
    ) {
        // Pre-add before the head CAS so concurrent `pop`/`take_all` can never
        // observe a published node whose count has not yet been recorded.
        let prev_count = self.state.count.fetch_add(len, Ordering::SeqCst);
        // SAFETY: forwarded contract, with `len` pre-added above.
        unsafe { self.cas_splice(head, tail) };
        if prev_count == 0 {
            on_non_empty();
        }
    }

    /// Lock-free chain push (always succeeds without waiting on reclamation).
    ///
    /// # Safety
    ///
    /// As [`Self::push_chain`].
    #[inline]
    pub(crate) unsafe fn try_push_chain(
        &self,
        head: *mut Segment,
        tail: *mut Segment,
        len: usize,
    ) -> bool {
        // SAFETY: forwarded contract.
        unsafe { self.try_push_chain_with(head, tail, len, || {}) }
    }

    /// Lock-free [`Self::try_push_chain`] invoking `on_non_empty` on `0 -> >= 1`.
    ///
    /// # Safety
    ///
    /// As [`Self::try_push_chain`]; `on_non_empty` must not re-enter this stack.
    #[inline]
    pub(crate) unsafe fn try_push_chain_with(
        &self,
        head: *mut Segment,
        tail: *mut Segment,
        len: usize,
        on_non_empty: impl FnOnce(),
    ) -> bool {
        // SAFETY: lock-free CAS splice never acquires `reclaim_lock`.
        unsafe { self.push_chain_with(head, tail, len, on_non_empty) };
        true
    }

    /// Advisory total bytes currently retained on the stack.
    #[inline(always)]
    pub(crate) fn bytes(&self) -> usize {
        self.state.bytes()
    }

    /// Pushes `segment` and pre-adds `bytes`, invoking `on_non_empty` on the
    /// `0 -> >= 1` count transition.
    ///
    /// # Safety
    ///
    /// As [`Self::push`]; `bytes` must equal the segment's retained mapping
    /// size, and `on_non_empty` must not re-enter this stack.
    #[inline]
    pub(crate) unsafe fn push_with_bytes_and(
        &self,
        segment: *mut Segment,
        bytes: usize,
        on_non_empty: impl FnOnce(),
    ) {
        // SAFETY: forwarded — a lone segment is a one-node chain.
        unsafe { self.push_chain_with_bytes_and(segment, segment, 1, bytes, on_non_empty) };
    }

    /// Pushes a pre-linked chain of `len` segments and pre-adds `bytes` before
    /// the head CAS so concurrent `pop`/`take_all_with_bytes_and` cannot
    /// underflow.
    ///
    /// # Safety
    ///
    /// As [`Self::push_chain`]; `bytes` must equal the sum of the chain's sizes,
    /// and `on_non_empty` must not re-enter this stack.
    #[inline]
    pub(crate) unsafe fn push_chain_with_bytes_and(
        &self,
        head: *mut Segment,
        tail: *mut Segment,
        len: usize,
        bytes: usize,
        on_non_empty: impl FnOnce(),
    ) {
        self.state.bytes.fetch_add(bytes, Ordering::SeqCst);
        let prev_count = self.state.count.fetch_add(len, Ordering::SeqCst);
        // SAFETY: forwarded contract, with `bytes` and `len` pre-added above.
        unsafe { self.cas_splice(head, tail) };
        if prev_count == 0 {
            on_non_empty();
        }
    }

    /// Pops the head segment, returning null when empty, decrementing the count
    /// and clearing the popped segment's `next_free_segment`.
    #[inline]
    pub(crate) fn pop(&self) -> *mut Segment {
        self.pop_inner_with::<false>(true, || {})
    }

    /// [`Self::pop`] invoking `on_empty` when the pop drains the count to zero.
    #[inline]
    pub(crate) fn pop_with(&self, on_empty: impl FnOnce()) -> *mut Segment {
        self.pop_inner_with::<false>(true, on_empty)
    }

    /// Pops the head segment and subtracts its `huge_mapping_bytes`, invoking
    /// `on_empty` when the count drains to zero.
    #[inline]
    pub(crate) fn pop_with_bytes_and(&self, on_empty: impl FnOnce()) -> *mut Segment {
        self.pop_inner_with::<true>(true, on_empty)
    }

    #[inline]
    fn pop_inner_with<const TRACK_BYTES: bool>(
        &self,
        fire_on_empty: bool,
        on_empty: impl FnOnce(),
    ) -> *mut Segment {
        if self.state.count.load(Ordering::Acquire) == 0 {
            return core::ptr::null_mut();
        }
        let popped;
        {
            let _pin = self.reclaim.pin_reader();
            let mut current = self.state.head.load(Ordering::SeqCst);
            loop {
                let current_ptr = TaggedHead::ptr(current);
                if current_ptr.is_null() {
                    return core::ptr::null_mut();
                }
                // SAFETY: `_pin` prevents concurrent `take_all*` or winning
                // `pop`s from returning/unmapping `current_ptr` while we load
                // its atomic successor link.
                let next_ptr = unsafe { (*current_ptr).next_free_segment.load(Ordering::Relaxed) };
                let next = TaggedHead::tagged_successor(next_ptr, current);
                match self.state.head.compare_exchange_weak(
                    current,
                    next,
                    Ordering::SeqCst,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        popped = current_ptr;
                        break;
                    }
                    Err(actual) => current = actual,
                }
            }
        }
        // `_pin` has been released before any quiescent wait.
        if self.reclaim.has_active_readers() {
            let _guard = self.reclaim_lock.lock();
            self.reclaim.quiesce_locked();
        }
        let prev_count = self.state.count.fetch_sub(1, Ordering::SeqCst);
        if TRACK_BYTES {
            // SAFETY: `popped` is exclusively owned after quiescence.
            let bytes = unsafe { (*popped).huge_mapping_bytes.get() };
            self.state.bytes.fetch_sub(bytes, Ordering::SeqCst);
        }
        if fire_on_empty && prev_count == 1 {
            on_empty();
        }
        // SAFETY: `popped` is exclusively owned after quiescence.
        unsafe {
            (*popped)
                .next_free_segment
                .store(core::ptr::null_mut(), Ordering::Relaxed);
        }
        popped
    }

    /// Bounded lock-free pop-and-repush scan returning the first segment
    /// satisfying `fits`.
    ///
    /// Rejected segments are preserved in a private chain and spliced back in
    /// one CAS after the scan, keeping stack link order intact.
    ///
    /// # Safety
    ///
    /// `fits` receives an exclusively owned popped segment and must not
    /// re-enter this stack. `on_non_empty` and `on_empty` must not re-enter
    /// this stack.
    #[inline]
    pub(crate) unsafe fn pop_first_matching_with<const TRACK_BYTES: bool>(
        &self,
        fits: &impl Fn(*mut Segment) -> bool,
        on_non_empty: impl FnOnce(),
        on_empty: impl FnOnce(),
    ) -> *mut Segment {
        let max_probes = self
            .state
            .count
            .load(Ordering::Acquire)
            .min(GlobalHugePool::MAX_CACHED_HUGE_BLOCKS);
        if max_probes == 0 {
            return core::ptr::null_mut();
        }
        let mut found: *mut Segment = core::ptr::null_mut();
        let mut rej_head: *mut Segment = core::ptr::null_mut();
        let mut rej_tail: *mut Segment = core::ptr::null_mut();
        let mut rej_len = 0usize;
        let mut rej_bytes = 0usize;

        for _ in 0..max_probes {
            let node = self.pop_inner_with::<TRACK_BYTES>(false, || {});
            if node.is_null() {
                break;
            }
            // SAFETY: `node` is exclusively owned after `pop_inner_with`.
            if fits(node) {
                found = node;
                break;
            }
            // SAFETY: `node` is exclusively owned; link onto private tail.
            unsafe {
                (*node)
                    .next_free_segment
                    .store(core::ptr::null_mut(), Ordering::Relaxed);
                if rej_tail.is_null() {
                    rej_head = node;
                } else {
                    (*rej_tail).next_free_segment.store(node, Ordering::Relaxed);
                }
                if TRACK_BYTES {
                    rej_bytes += (*node).huge_mapping_bytes.get();
                }
            }
            rej_tail = node;
            rej_len += 1;
        }

        if rej_len > 0 {
            if TRACK_BYTES {
                // SAFETY: `rej_head..=rej_tail` is a private chain of `rej_len`
                // segments summing to `rej_bytes`.
                unsafe {
                    self.push_chain_with_bytes_and(
                        rej_head,
                        rej_tail,
                        rej_len,
                        rej_bytes,
                        on_non_empty,
                    );
                }
            } else {
                // SAFETY: `rej_head..=rej_tail` is a private chain of `rej_len`
                // segments.
                unsafe { self.push_chain_with(rej_head, rej_tail, rej_len, on_non_empty) };
            }
        } else if !found.is_null() && self.len_seqcst() == 0 {
            on_empty();
        }
        found
    }

    /// Walks a detached chain, returning `(walked_len, walked_bytes)`.
    #[inline]
    fn walk_detached<const TRACK_BYTES: bool>(mut head: *mut Segment) -> (usize, usize) {
        let mut len = 0usize;
        let mut bytes = 0usize;
        while !head.is_null() {
            // SAFETY: `head` was detached and quiesced under `reclaim_lock`, so
            // no other thread can reach or mutate any node in the chain.
            unsafe {
                if TRACK_BYTES {
                    bytes += (*head).huge_mapping_bytes.get();
                }
                head = (*head).next_free_segment.load(Ordering::Relaxed);
            }
            len += 1;
        }
        (len, bytes)
    }

    /// Detaches the entire chain after quiescing active readers, returning its
    /// head (or null) and exact detached length.
    #[inline]
    pub(crate) fn take_all(&self) -> (*mut Segment, usize) {
        self.take_all_with(|| {})
    }

    /// [`Self::take_all`] invoking `on_empty` when the stack drains to zero.
    #[inline]
    pub(crate) fn take_all_with(&self, on_empty: impl FnOnce()) -> (*mut Segment, usize) {
        let _guard = self.reclaim_lock.lock();
        let head = TaggedHead::ptr(self.state.head.swap_null(Ordering::SeqCst));
        self.reclaim.quiesce_locked();
        let (walked_len, _) = Self::walk_detached::<false>(head);
        if walked_len > 0 {
            let prev = self.state.count.fetch_sub(walked_len, Ordering::SeqCst);
            if prev == walked_len {
                on_empty();
            }
        }
        (head, walked_len)
    }

    /// Detaches the entire chain after quiescing active readers, returning its
    /// exact `(head, count, bytes)` tuple and invoking `on_empty` when drained
    /// to zero.
    #[inline]
    pub(crate) fn take_all_with_bytes_and(
        &self,
        on_empty: impl FnOnce(),
    ) -> (*mut Segment, usize, usize) {
        let _guard = self.reclaim_lock.lock();
        let head = TaggedHead::ptr(self.state.head.swap_null(Ordering::SeqCst));
        self.reclaim.quiesce_locked();
        let (walked_len, walked_bytes) = Self::walk_detached::<true>(head);
        if walked_len > 0 {
            let prev = self.state.count.fetch_sub(walked_len, Ordering::SeqCst);
            self.state.bytes.fetch_sub(walked_bytes, Ordering::SeqCst);
            if prev == walked_len {
                on_empty();
            }
        }
        (head, walked_len, walked_bytes)
    }

    #[inline]
    pub(crate) fn lock_for_fork(&self) {
        self.reclaim_lock.lock_raw();
    }

    /// # Safety
    ///
    /// Caller must hold `reclaim_lock` via [`Self::lock_for_fork`].
    #[inline]
    pub(crate) unsafe fn unlock_for_fork(&self) {
        // SAFETY: forwarded from caller.
        unsafe { self.reclaim_lock.unlock_raw() };
    }

    /// Resets reader epoch counts, recomputes exact `count` (and `bytes` when
    /// `TRACK_BYTES`) from the published `head` chain, and releases
    /// `reclaim_lock` in a forked child.
    ///
    /// # Safety
    ///
    /// Caller must be executing in the single-threaded `pthread_atfork` child
    /// handler after [`Self::lock_for_fork`].
    #[inline]
    pub(crate) unsafe fn reset_for_fork_child<const TRACK_BYTES: bool>(&self) -> (usize, usize) {
        self.reclaim.reset_for_fork_child();
        let head = TaggedHead::ptr(self.state.head.load(Ordering::Relaxed));
        let (walked_len, walked_bytes) = Self::walk_detached::<TRACK_BYTES>(head);
        self.state.count.store(walked_len, Ordering::SeqCst);
        if TRACK_BYTES {
            self.state.bytes.store(walked_bytes, Ordering::SeqCst);
        }
        // SAFETY: forwarded from caller.
        unsafe { self.reclaim_lock.unlock_raw() };
        (walked_len, walked_bytes)
    }
}

#[cfg(test)]
mod tests;
