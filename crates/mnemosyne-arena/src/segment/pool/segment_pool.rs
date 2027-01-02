//! The global segment pool: one [`NodeSegmentPool`] per NUMA bucket, with
//! the telemetry counters summed across nodes.

use crate::numa::current_numa_node;
use crate::segment::pool::SegmentPoolStats;
use crate::segment::pool::cache_aligned::CacheAlignedAtomicUsize;
use crate::segment::pool::list::NodeSegmentPool;
use crate::segment::pool::numa_bucket::{
    NUMA_BUCKETS, bucket_index as numa_bucket, bucket_slot, steal_from_masked,
};
use core::sync::atomic::Ordering;
use mnemosyne_core::types::Segment;

const _: () = assert!(NUMA_BUCKETS <= usize::BITS as usize);

/// A NUMA-aware reclamation-safe global pool of free segments partitioned by socket node.
pub struct GlobalSegmentPool {
    nodes: [NodeSegmentPool; NUMA_BUCKETS],
    /// Bitmask of NUMA buckets holding at least one retained segment.
    ///
    /// Updated with `SeqCst` on `0 -> >=1` push transitions and `>=1 -> 0`
    /// drain transitions. `mark_node_empty` re-checks `retained_count_seqcst()`
    /// after clearing the bit so a concurrent push can never be lost.
    non_empty_nodes: CacheAlignedAtomicUsize,
}

impl GlobalSegmentPool {
    /// Creates a new empty `GlobalSegmentPool` with `NUMA_BUCKETS` node sub-pools.
    pub const fn new() -> Self {
        // Derive the array length from the `NUMA_BUCKETS` SSOT rather than a
        // hand-written literal, so the fan-out can never drift from the constant.
        Self {
            nodes: [const { NodeSegmentPool::new() }; NUMA_BUCKETS],
            non_empty_nodes: CacheAlignedAtomicUsize::new(0),
        }
    }

    #[inline(always)]
    fn mark_node_non_empty(&self, slot: usize) {
        self.non_empty_nodes
            .value
            .fetch_or(1usize << slot, Ordering::SeqCst);
        if self.nodes[slot].retained_count_seqcst() == 0 {
            self.mark_node_empty(slot);
        }
    }

    #[inline(always)]
    fn mark_node_empty(&self, slot: usize) {
        self.non_empty_nodes
            .value
            .fetch_and(!(1usize << slot), Ordering::SeqCst);
        if self.nodes[slot].retained_count_seqcst() > 0 {
            self.non_empty_nodes
                .value
                .fetch_or(1usize << slot, Ordering::SeqCst);
        }
    }

    /// Pushes a segment back to the correct NUMA node pool without applying a retention limit.
    ///
    /// # Safety
    ///
    /// The `segment` pointer must be a valid, initialized, and exclusive pointer to a
    /// `Segment` structure.
    #[inline]
    pub unsafe fn push_unbounded(&self, segment: *mut Segment) {
        // SAFETY: by this function's contract `segment` is a valid, initialized,
        // exclusively-owned `Segment`, so reading its `numa_node` field is sound.
        let slot = bucket_slot(numa_bucket(unsafe { (*segment).numa_node }));
        // SAFETY: `segment` is valid, initialized, and exclusively owned per
        // this function's contract, which is exactly the node pool's contract.
        unsafe {
            self.nodes[slot].push_unbounded_with(segment, || self.mark_node_non_empty(slot));
        }
    }

    /// Pushes a segment back to its originating NUMA node pool if retention limit permits.
    ///
    /// # Safety
    ///
    /// The `segment` pointer must be a valid, initialized, and exclusive pointer to a
    /// `Segment` structure.
    #[inline]
    pub unsafe fn try_push_retained(&self, segment: *mut Segment) -> bool {
        // SAFETY: by this function's contract `segment` is a valid, initialized,
        // exclusively-owned `Segment`, so reading its `numa_node` field is sound.
        let slot = bucket_slot(numa_bucket(unsafe { (*segment).numa_node }));
        // SAFETY: `segment` is valid, initialized, and exclusively owned per
        // this function's contract, which is exactly the node pool's contract.
        unsafe {
            self.nodes[slot].try_push_retained_with(segment, || self.mark_node_non_empty(slot))
        }
    }

    /// Pushes a pre-linked chain back in one lock acquisition, without applying
    /// a retention limit.
    ///
    /// The whole chain lands in the bucket of `head`'s NUMA node. A chain built
    /// by one thread's teardown is node-homogeneous in practice, and a node
    /// mismatch costs only locality: [`Self::pop`] steals across buckets, so
    /// placement never affects correctness.
    ///
    /// # Safety
    ///
    /// As [`NodeSegmentPool::push_chain_unbounded`].
    #[inline]
    pub unsafe fn push_chain_unbounded(&self, head: *mut Segment, tail: *mut Segment, len: usize) {
        // SAFETY: by contract `head` is a valid, initialized, exclusively-owned
        // `Segment`, so reading its `numa_node` field is sound.
        let slot = bucket_slot(numa_bucket(unsafe { (*head).numa_node }));
        // SAFETY: forwarded contract — an exclusively-owned chain whose
        // ownership transfers to the node pool.
        unsafe {
            self.nodes[slot].push_chain_unbounded_with(head, tail, len, || {
                self.mark_node_non_empty(slot);
            });
        }
    }

    /// [`Self::push_chain_unbounded`] targeting an explicit NUMA bucket slot.
    ///
    /// # Safety
    ///
    /// As [`NodeSegmentPool::push_chain_unbounded`].
    #[inline]
    pub(crate) unsafe fn push_chain_to_node(
        &self,
        node: usize,
        head: *mut Segment,
        tail: *mut Segment,
        len: usize,
    ) {
        let slot = bucket_slot(node);
        // SAFETY: forwarded contract.
        unsafe {
            self.nodes[slot].push_chain_unbounded_with(head, tail, len, || {
                self.mark_node_non_empty(slot);
            });
        }
    }

    /// [`Self::push_chain_unbounded`] for a caller that must not wait on the
    /// pool's lifetime lock, such as a destructor.
    ///
    /// # Safety
    ///
    /// As [`Self::push_chain_unbounded`]; ownership transfers only when this
    /// returns `true`.
    #[inline]
    pub unsafe fn try_push_chain_unbounded(
        &self,
        head: *mut Segment,
        tail: *mut Segment,
        len: usize,
    ) -> bool {
        // SAFETY: as `push_chain_unbounded` — `head` is a live owned `Segment`.
        let slot = bucket_slot(numa_bucket(unsafe { (*head).numa_node }));
        // SAFETY: forwarded contract — as `push_chain_unbounded`.
        unsafe {
            self.nodes[slot].try_push_chain_unbounded_with(head, tail, len, || {
                self.mark_node_non_empty(slot);
            })
        }
    }

    /// [`Self::try_push_retained`] for a caller that must not wait on the
    /// pool's lifetime lock, such as a destructor.
    ///
    /// # Safety
    ///
    /// The `segment` pointer must be a valid, initialized, and exclusive pointer to a
    /// `Segment` structure. Ownership transfers only when this returns `true`.
    #[inline]
    pub unsafe fn try_push_retained_without_waiting(&self, segment: *mut Segment) -> bool {
        // SAFETY: by this function's contract `segment` is a valid, initialized,
        // exclusively-owned `Segment`, so reading its `numa_node` field is sound.
        let slot = bucket_slot(numa_bucket(unsafe { (*segment).numa_node }));
        // SAFETY: `segment` is valid, initialized, and exclusively owned per
        // this function's contract, which is exactly the node pool's contract.
        unsafe {
            self.nodes[slot]
                .try_push_retained_without_waiting_with(segment, || self.mark_node_non_empty(slot))
        }
    }

    /// Pops a segment from the calling thread's NUMA node pool, stealing from other nodes if empty.
    #[inline]
    pub fn pop(&self) -> Option<*mut Segment> {
        let mut node = numa_bucket(current_numa_node());
        // 1. Try local node first
        let local_slot = bucket_slot(node);
        if let Some(segment) = self.nodes[local_slot].pop_with(|| self.mark_node_empty(local_slot))
        {
            return Some(segment);
        }
        // Local node cache miss: refresh our TLS cached NUMA node ID in case we migrated,
        // but rate-limit the OS query to avoid system call overhead under high contention/miss rates.
        #[cfg(feature = "std")]
        let mut refreshed = false;
        #[cfg(feature = "std")]
        std::thread_local! {
            // clippy 1.97.0 false positive: the initialiser is already
            // `const { Cell::new(0) }`; the lint misfires because it does not
            // recognise the `const { .. }` block form. Retire when the pinned
            // toolchain advances past the regression (ATLAS-MNEMOSYNE-CI-1).
            static MISS_COUNT: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
        }
        #[cfg(feature = "std")]
        let new_node = MISS_COUNT.with(|c| {
            let count = c.get();
            if count >= 31 {
                c.set(0);
                refreshed = true;
                numa_bucket(crate::numa::refresh_numa_node())
            } else {
                c.set(count + 1);
                node
            }
        });
        #[cfg(not(feature = "std"))]
        let new_node = numa_bucket(crate::numa::refresh_numa_node());

        #[cfg(feature = "std")]
        if refreshed && new_node != node {
            node = new_node;
            let refreshed_slot = bucket_slot(node);
            if let Some(segment) =
                self.nodes[refreshed_slot].pop_with(|| self.mark_node_empty(refreshed_slot))
            {
                return Some(segment);
            }
        }
        #[cfg(not(feature = "std"))]
        if new_node != node {
            node = new_node;
            let refreshed_slot = bucket_slot(node);
            if let Some(segment) =
                self.nodes[refreshed_slot].pop_with(|| self.mark_node_empty(refreshed_slot))
            {
                return Some(segment);
            }
        }
        // 2. Steal only from other NUMA nodes that currently hold retained segments.
        let active_mask = self.non_empty_nodes.value.load(Ordering::Acquire);
        steal_from_masked(node, active_mask, |other| {
            let other_slot = bucket_slot(other);
            self.nodes[other_slot].pop_with(|| self.mark_node_empty(other_slot))
        })
    }

    /// Snapshot of the exact non-empty NUMA bucket bitmask.
    #[inline]
    pub(crate) fn non_empty_nodes_mask(&self) -> usize {
        const ALL_NODES_MASK: usize = usize::MAX >> (usize::BITS as usize - NUMA_BUCKETS);
        self.non_empty_nodes.value.load(Ordering::Acquire) & ALL_NODES_MASK
    }

    /// Detaches one NUMA bucket's entire retained chain under a single lock,
    /// clearing its non-empty bit atomically under the same lock.
    #[inline]
    pub(crate) fn take_all_node(&self, node: usize) -> (*mut Segment, usize) {
        let slot = bucket_slot(node);
        self.nodes[slot].take_all_with(|| self.mark_node_empty(slot))
    }

    #[inline(always)]
    fn sum_node_metric<F>(&self, metric: F) -> usize
    where
        F: Fn(&NodeSegmentPool) -> usize,
    {
        self.nodes.iter().map(metric).sum()
    }

    /// Segments currently cached across every node pool.
    #[inline]
    pub fn retained_count(&self) -> usize {
        self.sum_node_metric(NodeSegmentPool::retained_count)
    }

    /// Cumulative segments returned to the OS by purges, summed over nodes.
    #[inline]
    pub fn purged_count(&self) -> usize {
        self.sum_node_metric(NodeSegmentPool::purged_count)
    }

    /// Cumulative purge passes recorded, summed over nodes.
    #[inline]
    pub fn purge_call_count(&self) -> usize {
        self.sum_node_metric(NodeSegmentPool::purge_call_count)
    }

    #[inline]
    pub(crate) fn record_purge(&self, count: usize) {
        let node = numa_bucket(current_numa_node());
        self.nodes[bucket_slot(node)].record_purge(count);
    }

    /// Cumulative segments whose physical backing a confirmed `page_reset` released while they stayed cached, summed over nodes.
    #[inline]
    pub fn reset_segments_count(&self) -> usize {
        self.sum_node_metric(NodeSegmentPool::reset_segments_count)
    }

    /// Cumulative reset passes recorded, summed over nodes.
    #[inline]
    pub fn reset_call_count(&self) -> usize {
        self.sum_node_metric(NodeSegmentPool::reset_call_count)
    }

    #[inline]
    pub(crate) fn record_reset(&self, count: usize) {
        let node = numa_bucket(current_numa_node());
        self.nodes[bucket_slot(node)].record_reset(count);
    }

    /// Cumulative purge-and-retry attempts after a first OS allocation
    /// failure (`allocate_segment`'s OOM recovery path), summed over nodes.
    #[inline]
    pub fn oom_retry_count(&self) -> usize {
        self.nodes.iter().map(|n| n.oom_retry_count()).sum()
    }

    /// Cumulative purge-and-retry attempts whose retried `B::allocate` call
    /// succeeded, summed over nodes — a subset of [`Self::oom_retry_count`].
    #[inline]
    pub fn oom_retry_success_count(&self) -> usize {
        self.nodes.iter().map(|n| n.oom_retry_success_count()).sum()
    }

    /// Records one purge-and-retry attempt against the calling thread's NUMA
    /// node pool, matching [`Self::record_purge`]'s node-attribution
    /// convention — the retry itself is not node-scoped (it follows a
    /// pool-wide purge), so attributing it to the calling thread's node is
    /// as meaningful as any other choice and keeps one counter family per
    /// node rather than adding a separate global counter.
    #[inline]
    pub(crate) fn record_oom_retry(&self, succeeded: bool) {
        let node = numa_bucket(current_numa_node());
        self.nodes[bucket_slot(node)].record_oom_retry(succeeded);
    }

    /// Returns a point-in-time snapshot of the pool's key counters.
    ///
    /// Useful for diagnostic logging and telemetry. All fields are read
    /// with `Relaxed` ordering — they are individually monotone-increasing,
    /// not jointly consistent.
    #[inline]
    #[must_use]
    pub fn stats(&self) -> SegmentPoolStats {
        let mut retained = 0;
        let mut purged_segments = 0;
        let mut purge_calls = 0;
        let mut reset_segments = 0;
        let mut reset_calls = 0;
        let mut oom_retries = 0;
        let mut oom_retry_successes = 0;
        for node in &self.nodes {
            retained += node.retained_count();
            purged_segments += node.purged_count();
            purge_calls += node.purge_call_count();
            reset_segments += node.reset_segments_count();
            reset_calls += node.reset_call_count();
            oom_retries += node.oom_retry_count();
            oom_retry_successes += node.oom_retry_success_count();
        }
        SegmentPoolStats {
            retained,
            purged_segments,
            purge_calls,
            reset_segments,
            reset_calls,
            oom_retries,
            oom_retry_successes,
        }
    }

    pub(crate) fn lock_all_for_fork(&self) {
        for node in &self.nodes {
            node.lock_for_fork();
        }
    }

    /// # Safety
    ///
    /// Caller must hold all node locks via [`Self::lock_all_for_fork`].
    pub(crate) unsafe fn unlock_all_for_fork(&self) {
        for node in self.nodes.iter().rev() {
            // SAFETY: unlocked in exact reverse order of `lock_all_for_fork`.
            unsafe { node.unlock_for_fork() };
        }
    }

    /// # Safety
    ///
    /// Caller must be executing in the single-threaded `pthread_atfork` child
    /// handler after [`Self::lock_all_for_fork`].
    pub(crate) unsafe fn reset_all_for_fork_child(&self) {
        let mut non_empty_mask = 0usize;
        for (slot, node) in self.nodes.iter().enumerate().rev() {
            // SAFETY: reset in exact reverse order of `lock_all_for_fork`.
            if unsafe { node.reset_for_fork_child() } > 0 {
                non_empty_mask |= 1usize << slot;
            }
        }
        self.non_empty_nodes
            .value
            .store(non_empty_mask, Ordering::SeqCst);
    }
}

impl Default for GlobalSegmentPool {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}
