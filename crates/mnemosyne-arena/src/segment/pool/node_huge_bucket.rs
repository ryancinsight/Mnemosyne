//! Per-NUMA-node huge buckets: the size-bucketed stacks a node retains.
//!
//! [`super::huge_pool::GlobalHugePool`] owns one [`NodeHugePool`] per NUMA
//! node and decides what to retain; these types are the storage it decides
//! over, and they know nothing about that policy.

use super::cache_aligned::CacheAlignedAtomicUsize;
use super::huge_pool::HUGE_SIZE_BUCKETS;
use super::tagged_stack::TaggedSegmentStack;
use mnemosyne_core::types::Segment;

/// Number of ordered bands within one logarithmic huge-size bucket.
pub(super) const HUGE_BUCKET_BANDS: usize = 2;

/// Ordered half-bucket used to avoid scanning known-undersized mappings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HugeBucketBand {
    /// The lower half of the logarithmic bucket.
    Lower,
    /// The upper half of the logarithmic bucket.
    Upper,
}

impl HugeBucketBand {
    pub(super) const ALL: [Self; HUGE_BUCKET_BANDS] = [Self::Lower, Self::Upper];

    #[inline(always)]
    const fn index(self) -> usize {
        match self {
            Self::Lower => 0,
            Self::Upper => 1,
        }
    }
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

    /// Pushes a segment onto the selected ordered-band stack.
    ///
    /// # Safety
    ///
    /// `segment` must be a valid, initialized, and exclusively owned huge
    /// allocation segment. Ownership transfers to this bucket on success.
    #[inline]
    pub(super) unsafe fn push(&self, segment: *mut Segment, band: HugeBucketBand) {
        // SAFETY: the caller's contract guarantees that `segment` is valid and
        // initialized, so its page-0 size is readable before publication.
        let block_size = unsafe { (*segment).huge_mapping_bytes.get() };
        // SAFETY: forwarded contract — `segment` is an exclusively-owned huge
        // `Segment` whose ownership transfers to the stack with its exact size.
        unsafe { self.stacks[band.index()].push_with_bytes(segment, block_size) };
    }

    /// Pops the head segment from one ordered band, if any.
    #[inline]
    pub(super) fn pop_head(&self, band: HugeBucketBand) -> Option<*mut Segment> {
        let popped = self.stacks[band.index()].pop_with_bytes();
        (!popped.is_null()).then_some(popped)
    }

    /// Walks and unlinks the first segment matching `fits` under one lock acquisition.
    ///
    /// # Safety
    ///
    /// Same contract as [`TaggedSegmentStack::pop_first_matching`].
    #[inline]
    pub(super) unsafe fn pop_first_matching(
        &self,
        band: HugeBucketBand,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        // SAFETY: forwarded from caller contract.
        let popped = unsafe { self.stacks[band.index()].pop_first_matching::<true>(fits) };
        (!popped.is_null()).then_some(popped)
    }

    #[inline(always)]
    pub(super) fn retained_bytes(&self, band: HugeBucketBand) -> usize {
        self.stacks[band.index()].bytes()
    }

    /// Detaches both retained band chains along with each band's lock-consistent
    /// `(head, count, bytes)` tuple.
    #[inline]
    pub(super) fn take_all(&self) -> [(*mut Segment, usize, usize); HUGE_BUCKET_BANDS] {
        HugeBucketBand::ALL.map(|band| self.stacks[band.index()].take_all_with_bytes())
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
    /// Monotone bitmask of size buckets that have ever received a pushed block
    /// on this node, letting `pop` and `purge` skip never-used buckets in O(1).
    pub(crate) ever_pushed_buckets: CacheAlignedAtomicUsize,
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
            ever_pushed_buckets: CacheAlignedAtomicUsize::new(0),
        }
    }
}
