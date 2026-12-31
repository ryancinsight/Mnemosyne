//! Reclamation-safe intrusive stack of [`Segment`]s with an advisory retained
//! count — the single authoritative implementation of the tagged-pointer head
//! shared by the huge-allocation cache
//! ([`super::huge_pool`]) and the segment pool ([`super::list`]).
//!
//! Both pools previously hand-drove the identical push / pop / `take_all` CAS
//! loops over [`TaggedHead`]; centralizing them here means the head
//! lifetime and ordering discipline live in exactly one place. A per-stack
//! [`CacheAlignedSegmentLock`] covers every head observation and successor-link
//! dereference. This is required because a mutation tag rejects a stale CAS but
//! cannot stop a concurrent decay sweep from releasing the observed mapping
//! before the pointer is dereferenced.
//!
//! The tagged head and advisory count share one cache-line-packed
//! [`TaggedStackState`]. Stack mutation already holds the lifetime lock, so the
//! packed state preserves the synchronization contract while removing one
//! per-stack alignment block. The resulting layout is benchmark-gated because
//! lock-free `len` readers can still observe the count while stack mutation
//! updates the same line.

use super::cache_aligned::{CacheAlignedSegmentLock, TaggedHead, TaggedStackState};
use core::sync::atomic::Ordering;
use mnemosyne_core::types::Segment;

/// A reclamation-safe stack of `Segment`s linked through `next_free_segment`,
/// with an advisory length counter.
pub(crate) struct TaggedSegmentStack {
    /// Serializes head observation through successor access or detachment, so
    /// a detached mapping can be released after `take_all` returns.
    mutation_lock: CacheAlignedSegmentLock,
    /// Tagged head and advisory count packed into one cache line.
    state: TaggedStackState,
}

const _: () = assert!(
    core::mem::size_of::<TaggedSegmentStack>()
        == core::mem::size_of::<CacheAlignedSegmentLock>()
            + core::mem::size_of::<TaggedStackState>()
);

impl TaggedSegmentStack {
    /// Creates a new empty stack.
    pub(crate) const fn new() -> Self {
        Self {
            mutation_lock: CacheAlignedSegmentLock::new(),
            state: TaggedStackState::new(),
        }
    }

    /// Advisory number of segments currently on the stack (a `Relaxed` load;
    /// callers tolerate a small skew under concurrency).
    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.state.len()
    }

    /// Splices a pre-linked chain onto the stack and adds `len` to the count.
    ///
    /// The single publishing path behind every push form: a lone segment is
    /// just the `head == tail`, `len == 1` chain, so the tag and ordering
    /// discipline is written once.
    ///
    /// # Safety
    ///
    /// The caller must hold this stack's `mutation_lock`, and `head`/`tail`
    /// must satisfy [`Self::push_chain`]'s contract.
    #[inline]
    unsafe fn splice_locked(&self, head: *mut Segment, tail: *mut Segment, len: usize) {
        debug_assert!(!head.is_null() && !tail.is_null() && len >= 1);
        // `mutation_lock` serializes every stack mutation, so a plain load +
        // Release store replaces the redundant CAS loop and `fetch_add` RMW.
        let current = self.state.head.load(Ordering::Relaxed);
        let current_ptr = TaggedHead::ptr(current);
        // SAFETY: by contract the caller owns the whole chain exclusively and
        // holds `mutation_lock`, so linking `tail` to the current head is
        // unpublished until the Release store below.
        unsafe {
            (*tail)
                .next_free_segment
                .store(current_ptr, Ordering::Relaxed);
        }
        let next = TaggedHead::tagged_successor(head, current);
        self.state.head.store(next, Ordering::Release);
        let count = self.state.count.load(Ordering::Relaxed);
        self.state.count.store(count + len, Ordering::Release);
    }

    /// Pushes `segment` onto the stack and increments the count.
    ///
    /// Equivalent to `push_chain(segment, segment, 1)`.
    ///
    /// # Safety
    ///
    /// `segment` must be a valid, initialized, exclusively-owned `Segment`;
    /// ownership transfers to the stack.
    #[inline]
    pub(crate) unsafe fn push(&self, segment: *mut Segment) {
        // SAFETY: a lone segment is a one-node chain (head == tail, len == 1).
        unsafe { self.push_chain(segment, segment, 1) }
    }

    /// Pushes `segment` unless the lifetime lock is busy, reporting whether it
    /// was pushed. Equivalent to `try_push_chain(segment, segment, 1)`.
    ///
    /// # Safety
    ///
    /// As [`Self::push`]; ownership transfers to the stack only when this
    /// returns `true`.
    #[inline]
    pub(crate) unsafe fn try_push(&self, segment: *mut Segment) -> bool {
        // SAFETY: forwarded — a lone segment is a one-node chain.
        unsafe { self.try_push_chain(segment, segment, 1) }
    }

    /// Pushes a pre-linked chain of `len` segments in a single tagged CAS and
    /// adds `len` to the count.
    ///
    /// The chain becomes the top of the stack in its existing `head → tail`
    /// link order: after the splice, `pop` returns `head` first, then the
    /// chain's successors in order, then whatever was on the stack before
    /// (including nodes pushed concurrently during the CAS loop, which end up
    /// below `tail`). Cost is one CAS and one lock acquisition regardless of
    /// `len`, versus `len` of each for element-wise re-pushing.
    ///
    /// # Safety
    ///
    /// `head` and `tail` must be non-null, exclusively-owned `Segment`s linked
    /// through `next_free_segment` such that `tail` is reached from `head` in
    /// exactly `len - 1` hops (`len >= 1`); no other thread may reach any chain
    /// node. Ownership of every chain node transfers to the stack.
    #[inline]
    pub(crate) unsafe fn push_chain(&self, head: *mut Segment, tail: *mut Segment, len: usize) {
        let _guard = self.mutation_lock.lock();
        // SAFETY: forwarded contract, with the lock held by the guard above.
        unsafe { self.splice_locked(head, tail, len) };
    }

    /// Chain form of [`Self::try_push`].
    ///
    /// # Safety
    ///
    /// As [`Self::push_chain`]; ownership transfers to the stack only when this
    /// returns `true`.
    #[inline]
    pub(crate) unsafe fn try_push_chain(
        &self,
        head: *mut Segment,
        tail: *mut Segment,
        len: usize,
    ) -> bool {
        let Some(_guard) = self.mutation_lock.try_lock() else {
            return false;
        };
        // SAFETY: forwarded contract, with the lock held by the guard above.
        unsafe { self.splice_locked(head, tail, len) };
        true
    }

    /// Advisory total bytes currently retained on the stack.
    #[inline(always)]
    pub(crate) fn bytes(&self) -> usize {
        self.state.bytes()
    }

    /// Pushes `segment` and adds `bytes` under the stack's lifetime lock.
    ///
    /// # Safety
    ///
    /// As [`Self::push`]; `bytes` must equal the segment's retained mapping size.
    #[inline]
    pub(crate) unsafe fn push_with_bytes(&self, segment: *mut Segment, bytes: usize) {
        // SAFETY: forwarded — a lone segment is a one-node chain.
        unsafe { self.push_chain_with_bytes(segment, segment, 1, bytes) };
    }

    /// Pushes a pre-linked chain of `len` segments and adds `bytes` under the
    /// stack's lifetime lock so concurrent `take_all_with_bytes` cannot drift.
    ///
    /// # Safety
    ///
    /// As [`Self::push_chain`]; `bytes` must equal the sum of the chain's sizes.
    #[inline]
    pub(crate) unsafe fn push_chain_with_bytes(
        &self,
        head: *mut Segment,
        tail: *mut Segment,
        len: usize,
        bytes: usize,
    ) {
        let _guard = self.mutation_lock.lock();
        // SAFETY: forwarded contract, with the lock held by the guard above.
        unsafe { self.splice_locked(head, tail, len) };
        let current_bytes = self.state.bytes.load(Ordering::Relaxed);
        self.state
            .bytes
            .store(current_bytes + bytes, Ordering::Relaxed);
    }

    /// Pops the head segment, returning null when empty, decrementing the count
    /// and clearing the popped segment's `next_free_segment`.
    ///
    /// The mutation lock keeps the observed head mapping alive through the
    /// successor dereference and removal. The tag remains a structural check
    /// against stale head state but is not treated as a reclamation mechanism.
    #[inline]
    pub(crate) fn pop(&self) -> *mut Segment {
        self.pop_inner::<false>()
    }

    /// Pops the head segment and subtracts its `huge_mapping_bytes` while
    /// holding `mutation_lock`, preventing underflow races with `take_all_with_bytes`.
    #[inline]
    pub(crate) fn pop_with_bytes(&self) -> *mut Segment {
        self.pop_inner::<true>()
    }

    #[inline]
    fn pop_inner<const TRACK_BYTES: bool>(&self) -> *mut Segment {
        // Lock-free empty pre-check avoids spinning/acquiring `mutation_lock`
        // across empty NUMA buckets on cold pool misses.
        if self.state.count.load(Ordering::Acquire) == 0 {
            return core::ptr::null_mut();
        }
        let _guard = self.mutation_lock.lock();
        if self.state.count.load(Ordering::Relaxed) == 0 {
            return core::ptr::null_mut();
        }
        let current = self.state.head.load(Ordering::Acquire);
        let current_ptr = TaggedHead::ptr(current);
        if current_ptr.is_null() {
            return core::ptr::null_mut();
        }
        // SAFETY: `mutation_lock` serializes stack mutations and keeps
        // `current_ptr` alive while reading its link and detaching it.
        let next_ptr = unsafe { (*current_ptr).next_free_segment.load(Ordering::Relaxed) };
        let next = TaggedHead::tagged_successor(next_ptr, current);
        self.state.head.store(next, Ordering::Release);
        let count = self.state.count.load(Ordering::Relaxed);
        self.state.count.store(count - 1, Ordering::Release);
        if TRACK_BYTES {
            // SAFETY: `current_ptr` was detached under `mutation_lock`.
            let bytes = unsafe { (*current_ptr).huge_mapping_bytes.get() };
            let current_bytes = self.state.bytes.load(Ordering::Relaxed);
            self.state
                .bytes
                .store(current_bytes - bytes, Ordering::Relaxed);
        }
        // SAFETY: `current_ptr` is now exclusively owned by this thread.
        unsafe {
            (*current_ptr)
                .next_free_segment
                .store(core::ptr::null_mut(), Ordering::Relaxed);
        }
        current_ptr
    }

    /// Walks and unlinks the first segment satisfying `fits` under a single
    /// `mutation_lock` acquisition, avoiding per-reject pop/re-push cycles.
    ///
    /// # Safety
    ///
    /// `fits` receives a live segment pinned by `mutation_lock` and must not
    /// mutate stack links or re-enter this stack.
    #[inline]
    pub(crate) unsafe fn pop_first_matching<const TRACK_BYTES: bool>(
        &self,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> *mut Segment {
        if self.state.count.load(Ordering::Acquire) == 0 {
            return core::ptr::null_mut();
        }
        let _guard = self.mutation_lock.lock();
        let current = self.state.head.load(Ordering::Acquire);
        let mut prev: *mut Segment = core::ptr::null_mut();
        let mut node = TaggedHead::ptr(current);
        while !node.is_null() {
            // SAFETY: `node` is linked in this stack while `mutation_lock` is held.
            let next = unsafe { (*node).next_free_segment.load(Ordering::Relaxed) };
            // SAFETY: forwarded from caller contract; `node` is live under the lock.
            if fits(node) {
                if prev.is_null() {
                    let next_head = TaggedHead::tagged_successor(next, current);
                    self.state.head.store(next_head, Ordering::Release);
                } else {
                    // SAFETY: `prev` is the live predecessor under `mutation_lock`.
                    unsafe { (*prev).next_free_segment.store(next, Ordering::Relaxed) };
                }
                let count = self.state.count.load(Ordering::Relaxed);
                self.state.count.store(count - 1, Ordering::Release);
                if TRACK_BYTES {
                    // SAFETY: `node` is detached under `mutation_lock`.
                    let bytes = unsafe { (*node).huge_mapping_bytes.get() };
                    let current_bytes = self.state.bytes.load(Ordering::Relaxed);
                    self.state
                        .bytes
                        .store(current_bytes - bytes, Ordering::Relaxed);
                }
                // SAFETY: `node` is now exclusively owned by this thread.
                unsafe {
                    (*node)
                        .next_free_segment
                        .store(core::ptr::null_mut(), Ordering::Relaxed);
                }
                return node;
            }
            prev = node;
            node = next;
        }
        core::ptr::null_mut()
    }

    /// Detaches the entire chain in one atomic swap, returning its head (or
    /// null) and the prior count, leaving the stack empty.
    #[inline]
    pub(crate) fn take_all(&self) -> (*mut Segment, usize) {
        let _guard = self.mutation_lock.lock();
        let head = TaggedHead::ptr(self.state.head.swap_null(Ordering::Acquire));
        let count = self.state.count.swap(0, Ordering::Relaxed);
        (head, count)
    }

    /// Detaches the entire chain along with its prior count and byte total
    /// under one lock acquisition, leaving head, count, and bytes at zero.
    #[inline]
    pub(crate) fn take_all_with_bytes(&self) -> (*mut Segment, usize, usize) {
        let _guard = self.mutation_lock.lock();
        let head = TaggedHead::ptr(self.state.head.swap_null(Ordering::Acquire));
        let count = self.state.count.swap(0, Ordering::Relaxed);
        let bytes = self.state.bytes.swap(0, Ordering::Relaxed);
        (head, count, bytes)
    }
}

#[cfg(test)]
mod tests;
