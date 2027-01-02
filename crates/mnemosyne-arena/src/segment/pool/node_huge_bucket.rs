//! Per-NUMA-node huge buckets: the size-bucketed stacks a node retains.
//!
//! [`super::huge_pool::GlobalHugePool`] owns one [`NodeHugePool`] per NUMA
//! node and decides what to retain; these types are the storage it decides
//! over, and they know nothing about that policy.

use super::cache_aligned::{CacheAlignedAtomicUsize, CacheAlignedSegmentLock};
use super::huge_pool::HUGE_SIZE_BUCKETS;
use super::tagged_stack::TaggedSegmentStack;
use core::sync::atomic::Ordering;
use mnemosyne_core::types::Segment;

/// Number of ordered bands within one logarithmic huge-size bucket.
pub(super) const HUGE_BUCKET_BANDS: usize = 2;

const _: () = assert!(HUGE_SIZE_BUCKETS * HUGE_BUCKET_BANDS <= usize::BITS as usize);

/// Ordered half-bucket used to avoid scanning known-undersized mappings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HugeBucketBand {
    /// The lower half of the logarithmic bucket.
    Lower,
    /// The upper half of the logarithmic bucket.
    Upper,
}

impl HugeBucketBand {
    #[cfg(test)]
    pub(super) const ALL: [Self; HUGE_BUCKET_BANDS] = [Self::Lower, Self::Upper];

    #[inline(always)]
    pub(super) const fn index(self) -> usize {
        match self {
            Self::Lower => 0,
            Self::Upper => 1,
        }
    }

    #[inline(always)]
    pub(super) const fn from_index(index: usize) -> Self {
        if index == 0 { Self::Lower } else { Self::Upper }
    }
}

#[inline(always)]
pub(super) const fn band_bit(bucket_idx: usize, band: HugeBucketBand) -> usize {
    1usize << (bucket_idx * HUGE_BUCKET_BANDS + band.index())
}

/// A size-bucket for cached huge allocations.
///
/// `Send`/`Sync` are compiler-derived: the bucket holds one tagged stack per
/// ordered band plus its per-band retained-byte counters. The stack's
/// reclamation and tagged-head discipline is documented at the primitive.
pub struct NodeHugeBucket {
    stacks: [TaggedSegmentStack; HUGE_BUCKET_BANDS],
}

impl NodeHugeBucket {
    /// Creates a new empty `NodeHugeBucket`.
    pub const fn new() -> Self {
        Self {
            stacks: [const { TaggedSegmentStack::new() }; HUGE_BUCKET_BANDS],
        }
    }

    #[inline(always)]
    pub(super) fn count(&self) -> usize {
        self.stacks.iter().map(TaggedSegmentStack::len).sum()
    }

    /// Pushes a segment onto the selected ordered-band stack, invoking
    /// `on_non_empty` under that band's mutation lock if the band transitions
    /// from empty to non-empty.
    ///
    /// # Safety
    ///
    /// `segment` must be a valid, initialized, and exclusively owned huge
    /// allocation segment. Ownership transfers to this bucket on success.
    #[inline]
    pub(super) unsafe fn push_with(
        &self,
        segment: *mut Segment,
        band: HugeBucketBand,
        on_non_empty: impl FnOnce(),
    ) {
        // SAFETY: the caller's contract guarantees that `segment` is valid and
        // initialized, so its page-0 size is readable before publication.
        let block_size = unsafe { (*segment).huge_mapping_bytes.get() };
        // SAFETY: forwarded contract — `segment` is an exclusively-owned huge
        // `Segment` whose ownership transfers to the stack with its exact size.
        unsafe {
            self.stacks[band.index()].push_with_bytes_and(segment, block_size, on_non_empty);
        }
    }

    /// Pops the head segment from one ordered band, if any, invoking `on_empty`
    /// under that band's mutation lock if the band drains to zero.
    #[inline]
    pub(super) fn pop_head_with(
        &self,
        band: HugeBucketBand,
        on_empty: impl FnOnce(),
    ) -> Option<*mut Segment> {
        let popped = self.stacks[band.index()].pop_with_bytes_and(on_empty);
        (!popped.is_null()).then_some(popped)
    }

    /// Pops the first segment matching `fits` via bounded pop-and-repush,
    /// invoking `on_non_empty` if rejected segments are spliced back onto an
    /// empty stack or `on_empty` if the band drains to zero.
    ///
    /// # Safety
    ///
    /// Same contract as [`TaggedSegmentStack::pop_first_matching_with`].
    #[inline]
    pub(super) unsafe fn pop_first_matching_with(
        &self,
        band: HugeBucketBand,
        fits: &impl Fn(*mut Segment) -> bool,
        on_non_empty: impl FnOnce(),
        on_empty: impl FnOnce(),
    ) -> Option<*mut Segment> {
        // SAFETY: forwarded from caller contract.
        let popped = unsafe {
            self.stacks[band.index()].pop_first_matching_with::<true>(fits, on_non_empty, on_empty)
        };
        (!popped.is_null()).then_some(popped)
    }

    #[inline(always)]
    pub(super) fn retained_bytes(&self, band: HugeBucketBand) -> usize {
        self.stacks[band.index()].bytes()
    }

    #[inline(always)]
    pub(super) fn band_len_seqcst(&self, band: HugeBucketBand) -> usize {
        self.stacks[band.index()].len_seqcst()
    }

    /// Detaches one band's retained chain along with its exact
    /// `(head, count, bytes)` tuple, invoking `on_empty` if drained to zero.
    #[inline]
    pub(super) fn take_band_with(
        &self,
        band: HugeBucketBand,
        on_empty: impl FnOnce(),
    ) -> (*mut Segment, usize, usize) {
        self.stacks[band.index()].take_all_with_bytes_and(on_empty)
    }
}

impl Default for NodeHugeBucket {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// A reclamation-safe pool of cached huge allocations for a single NUMA node.
pub struct NodeHugePool {
    pub(crate) buckets: [NodeHugeBucket; HUGE_SIZE_BUCKETS],
    pub(crate) total_count: CacheAlignedAtomicUsize,
    /// Advisory total bytes of huge blocks retained on this node, maintained
    /// with one `Relaxed` add/sub alongside every `total_count` update.
    pub(crate) total_bytes: CacheAlignedAtomicUsize,
    /// Bitmask of `(bucket, band)` stacks holding at least one cached block on
    /// this node (bit `bucket_idx * 2 + band.index()`).
    pub(crate) non_empty_bands: CacheAlignedAtomicUsize,
    /// Leaf lock serializing `0 <-> nonzero` transitions between
    /// `non_empty_bands` and [`super::huge_pool::GlobalHugePool`]'s
    /// `non_empty_nodes` bitmask. Never touched on steady-state pushes/pops.
    pub(crate) active_mask_lock: CacheAlignedSegmentLock,
}

impl Default for NodeHugePool {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl NodeHugePool {
    /// Creates a new empty `NodeHugePool`.
    pub const fn new() -> Self {
        Self {
            buckets: [const { NodeHugeBucket::new() }; HUGE_SIZE_BUCKETS],
            total_count: CacheAlignedAtomicUsize::new(0),
            total_bytes: CacheAlignedAtomicUsize::new(0),
            non_empty_bands: CacheAlignedAtomicUsize::new(0),
            active_mask_lock: CacheAlignedSegmentLock::new(),
        }
    }

    #[inline]
    pub(super) fn mark_band_non_empty(
        &self,
        bucket_idx: usize,
        band: HugeBucketBand,
        bit: usize,
        global_nodes: &CacheAlignedAtomicUsize,
        node_bit: usize,
    ) {
        let _guard = self.active_mask_lock.lock();
        if self.buckets[bucket_idx].band_len_seqcst(band) == 0 {
            return;
        }
        let prev = self.non_empty_bands.value.load(Ordering::Relaxed);
        self.non_empty_bands
            .value
            .store(prev | bit, Ordering::SeqCst);
        if prev == 0 {
            global_nodes.value.fetch_or(node_bit, Ordering::SeqCst);
        }
    }

    #[inline]
    pub(super) fn mark_band_empty(
        &self,
        bucket_idx: usize,
        band: HugeBucketBand,
        bit: usize,
        global_nodes: &CacheAlignedAtomicUsize,
        node_bit: usize,
    ) {
        let _guard = self.active_mask_lock.lock();
        if self.buckets[bucket_idx].band_len_seqcst(band) > 0 {
            return;
        }
        let prev = self.non_empty_bands.value.load(Ordering::Relaxed);
        let next = prev & !bit;
        self.non_empty_bands.value.store(next, Ordering::SeqCst);
        if next == 0 {
            global_nodes.value.fetch_and(!node_bit, Ordering::SeqCst);
        }
    }

    pub(super) fn lock_all_for_fork(&self) {
        for bucket in &self.buckets {
            bucket.lock_all_for_fork();
        }
        self.active_mask_lock.lock_raw();
    }

    /// # Safety
    ///
    /// Caller must hold every bucket stack lock and `active_mask_lock` via
    /// [`Self::lock_all_for_fork`].
    pub(super) unsafe fn unlock_all_for_fork(&self) {
        // SAFETY: exact reverse order of `lock_all_for_fork`.
        unsafe { self.active_mask_lock.unlock_raw() };
        for bucket in self.buckets.iter().rev() {
            // SAFETY: exact reverse order.
            unsafe { bucket.unlock_all_for_fork() };
        }
    }

    /// # Safety
    ///
    /// Caller must be executing in the single-threaded `pthread_atfork` child
    /// handler after [`Self::lock_all_for_fork`].
    pub(super) unsafe fn reset_all_for_fork_child(&self) -> bool {
        let mut total_count = 0usize;
        let mut total_bytes = 0usize;
        let mut bands_mask = 0usize;
        // SAFETY: exact reverse order of `lock_all_for_fork`.
        unsafe { self.active_mask_lock.unlock_raw() };
        for (bucket_idx, bucket) in self.buckets.iter().enumerate().rev() {
            // SAFETY: exact reverse order.
            let (count, bytes, local_mask) = unsafe { bucket.reset_all_for_fork_child() };
            total_count = total_count.saturating_add(count);
            total_bytes = total_bytes.saturating_add(bytes);
            bands_mask |= local_mask << (bucket_idx * HUGE_BUCKET_BANDS);
        }
        self.total_count.value.store(total_count, Ordering::SeqCst);
        self.total_bytes.value.store(total_bytes, Ordering::SeqCst);
        self.non_empty_bands
            .value
            .store(bands_mask, Ordering::SeqCst);
        bands_mask != 0
    }
}

impl NodeHugeBucket {
    pub(super) fn lock_all_for_fork(&self) {
        for stack in &self.stacks {
            stack.lock_for_fork();
        }
    }

    /// # Safety
    ///
    /// Caller must hold all band stack locks via [`Self::lock_all_for_fork`].
    pub(super) unsafe fn unlock_all_for_fork(&self) {
        for stack in self.stacks.iter().rev() {
            // SAFETY: exact reverse order of `lock_all_for_fork`.
            unsafe { stack.unlock_for_fork() };
        }
    }

    /// # Safety
    ///
    /// Caller must be executing in the single-threaded `pthread_atfork` child
    /// handler after [`Self::lock_all_for_fork`].
    pub(super) unsafe fn reset_all_for_fork_child(&self) -> (usize, usize, usize) {
        let mut total_count = 0usize;
        let mut total_bytes = 0usize;
        let mut local_mask = 0usize;
        for (band_idx, stack) in self.stacks.iter().enumerate().rev() {
            // SAFETY: exact reverse order of `lock_all_for_fork`.
            let (count, bytes) = unsafe { stack.reset_for_fork_child::<true>() };
            total_count = total_count.saturating_add(count);
            total_bytes = total_bytes.saturating_add(bytes);
            if count > 0 {
                local_mask |= 1usize << band_idx;
            }
        }
        (total_count, total_bytes, local_mask)
    }
}
