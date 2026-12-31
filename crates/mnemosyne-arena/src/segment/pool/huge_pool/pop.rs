//! Retrieval path for the huge pool: [`GlobalHugePool::pop`] serves a request
//! from the local NUMA node first and then steals, bounded by the
//! over-provision cap, walking undersized bucket heads and restoring rejects
//! in a single splice.

use super::super::node_huge_bucket::HugeBucketBand;
use super::super::numa_bucket::{bucket_index as numa_bucket, bucket_slot, steal_from};
use super::GlobalHugePool;
use super::bucket::{
    HUGE_POP_FIT_CAP, HUGE_SIZE_BUCKETS, huge_bucket_band, huge_bucket_index, huge_bucket_midpoint,
};
use mnemosyne_core::constants::SEGMENT_ALIGN;
use mnemosyne_core::types::Segment;
use themis::NumaNodeId;

impl GlobalHugePool {
    /// Pops a huge block segment from the pool that is at least `size` bytes, stealing if needed.
    ///
    /// The block returned is bounded above by the `HUGE_POP_FIT_CAP`
    /// over-provision cap (a private crate constant, 4): buckets whose
    /// smallest block exceeds `HUGE_POP_FIT_CAP × size` are never used, so an
    /// oversized cached block misses (returns `None`) rather than
    /// over-committing RSS.
    ///
    /// # Safety
    ///
    /// The returned segment is exclusively owned by the caller.
    #[inline]
    pub unsafe fn pop(&self, size: usize, numa_node: NumaNodeId) -> Option<*mut Segment> {
        // SAFETY: forwarded; the predicate reads a segment this walk owns.
        unsafe {
            self.pop_fitting_inner::<false>(size, numa_node, &|segment: *mut Segment| {
                (*segment).huge_mapping_bytes.get() >= size
            })
        }
    }

    /// As [`pop`](Self::pop), with the caller deciding whether a block from
    /// the request's own bucket fits.
    ///
    /// `size` is the mapping length a fresh allocation would need and selects
    /// the bucket. That length reserves room for the worst alignment, so a
    /// block that is shorter can still hold the payload; only the caller knows
    /// the payload. Blocks from higher buckets are at least `size` long and
    /// are taken without asking.
    ///
    /// # Safety
    ///
    /// The returned segment is exclusively owned by the caller. `fits` is
    /// called with a live, initialized segment this walk owns exclusively. It
    /// must accept every segment of at least `size` mapped bytes and none that
    /// is more than `SEGMENT_ALIGN` short of it.
    #[inline]
    pub(crate) unsafe fn pop_fitting(
        &self,
        size: usize,
        numa_node: NumaNodeId,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        // SAFETY: forwarded with slack fitting enabled.
        unsafe { self.pop_fitting_inner::<true>(size, numa_node, fits) }
    }

    #[inline]
    unsafe fn pop_fitting_inner<const ALLOW_SLACK: bool>(
        &self,
        size: usize,
        numa_node: NumaNodeId,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        // No cached block is longer than `MAX_CACHED_HUGE_SIZE`, and alignment
        // room lets a block fall short of `size` by at most `SEGMENT_ALIGN`.
        let max_req = if ALLOW_SLACK {
            Self::MAX_CACHED_HUGE_SIZE + SEGMENT_ALIGN
        } else {
            Self::MAX_CACHED_HUGE_SIZE
        };
        if size > max_req {
            return None;
        }
        let start_node = numa_bucket(numa_node);
        let bucket_idx = huge_bucket_index(size);

        // SAFETY: `pop_from_node` returns an exclusively-owned segment on
        // success, matching this function's ownership contract.
        if let Some(res) =
            unsafe { self.pop_from_node::<ALLOW_SLACK>(size, start_node, bucket_idx, fits) }
        {
            return Some(res);
        }

        steal_from(start_node, |other_node| {
            // SAFETY: `pop_from_node` returns an exclusively-owned segment on
            // success; this closure only chooses the NUMA node traversal order.
            unsafe { self.pop_from_node::<ALLOW_SLACK>(size, other_node, bucket_idx, fits) }
        })
    }

    #[inline]
    unsafe fn pop_from_node<const ALLOW_SLACK: bool>(
        &self,
        size: usize,
        node: usize,
        start_bucket: usize,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        let pool_node = &self.nodes[bucket_slot(node)];
        if pool_node
            .totals
            .count
            .load(core::sync::atomic::Ordering::Relaxed)
            == 0
        {
            return None;
        }

        for bucket_idx in start_bucket..HUGE_SIZE_BUCKETS {
            if bucket_idx > start_bucket
                && (1usize << (bucket_idx + 13)) >= size.saturating_mul(HUGE_POP_FIT_CAP)
            {
                break;
            }

            let bucket = &pool_node.buckets[bucket_idx];
            if bucket.count() == 0 {
                if ALLOW_SLACK && bucket_idx == start_bucket {
                    // Check lower buckets within `SEGMENT_ALIGN` slack before
                    // falling back to oversized higher buckets.
                    // SAFETY: forwarded; `fits` inspects only segments owned by this walk.
                    if let Some(segment) =
                        unsafe { self.pop_slack_lower_buckets(pool_node, size, start_bucket, fits) }
                    {
                        return Some(segment);
                    }
                }
                continue;
            }

            let popped = if bucket_idx == start_bucket {
                match huge_bucket_band(size, start_bucket) {
                    HugeBucketBand::Lower => bucket
                        .pop_matching(HugeBucketBand::Lower, fits)
                        .or_else(|| bucket.pop_matching(HugeBucketBand::Upper, fits)),
                    HugeBucketBand::Upper => {
                        let first = bucket.pop_matching(HugeBucketBand::Upper, fits);
                        if first.is_some() {
                            first
                        } else if ALLOW_SLACK
                            && size.saturating_sub(SEGMENT_ALIGN)
                                <= huge_bucket_midpoint(start_bucket)
                        {
                            bucket.pop_matching(HugeBucketBand::Lower, fits)
                        } else {
                            None
                        }
                    }
                }
            } else {
                // Higher bucket: every retained block is at least `size`.
                match bucket.pop_head(HugeBucketBand::Lower) {
                    Some(segment) => Some(segment),
                    None => bucket.pop_head(HugeBucketBand::Upper),
                }
            };

            if let Some(segment) = popped {
                // SAFETY: the pop transferred exclusive ownership of `segment`
                // to this caller, so reading its `huge_mapping_bytes` is sound.
                let block_size = unsafe { (*segment).huge_mapping_bytes.get() };
                pool_node.totals.sub(1, block_size);
                return Some(segment);
            }

            if ALLOW_SLACK && bucket_idx == start_bucket {
                // Exact bucket held no fitting block; a mapping in a lower bucket
                // whose base needed less than `SEGMENT_ALIGN` rounding room can
                // still satisfy `fits`.
                // SAFETY: forwarded; `fits` inspects only segments owned by this walk.
                if let Some(segment) =
                    unsafe { self.pop_slack_lower_buckets(pool_node, size, start_bucket, fits) }
                {
                    return Some(segment);
                }
            }
        }
        None
    }

    /// Walks buckets strictly below `start_bucket` that can hold a mapping
    /// within `SEGMENT_ALIGN` bytes of `size` (e.g., a 2 MiB + 84 KiB mapping
    /// in bucket 8 satisfying a 4 MiB + 84 KiB derived layout in bucket 9 when
    /// its base address is already `SEGMENT_ALIGN`-aligned).
    ///
    /// # Safety
    ///
    /// Same ownership and `fits` contract as [`pop_fitting`](Self::pop_fitting).
    #[inline]
    unsafe fn pop_slack_lower_buckets(
        &self,
        pool_node: &super::NodeHugePool,
        size: usize,
        start_bucket: usize,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        let min_size = size.saturating_sub(SEGMENT_ALIGN);
        let min_bucket = huge_bucket_index(min_size);
        for bucket_idx in (min_bucket..start_bucket).rev() {
            let bucket = &pool_node.buckets[bucket_idx];
            if bucket.count() == 0 {
                continue;
            }
            let popped = bucket
                .pop_matching(HugeBucketBand::Upper, fits)
                .or_else(|| {
                    if min_size <= huge_bucket_midpoint(bucket_idx) {
                        bucket.pop_matching(HugeBucketBand::Lower, fits)
                    } else {
                        None
                    }
                });
            if let Some(segment) = popped {
                // SAFETY: the pop transferred exclusive ownership of `segment`
                // to this caller, so reading its `huge_mapping_bytes` is sound.
                let block_size = unsafe { (*segment).huge_mapping_bytes.get() };
                pool_node.totals.sub(1, block_size);
                return Some(segment);
            }
        }
        None
    }
}
