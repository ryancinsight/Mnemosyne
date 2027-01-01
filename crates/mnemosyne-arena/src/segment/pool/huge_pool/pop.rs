//! Retrieval path for the huge pool: [`GlobalHugePool::pop`] serves a request
//! from the local NUMA node first and then steals, bounded by the
//! over-provision cap, visiting previously populated buckets and
//! unlinking the first fit under each band’s mutation lock.

use super::super::node_huge_bucket::HugeBucketBand;
use super::super::numa_bucket::{bucket_index as numa_bucket, bucket_slot, steal_from_masked};
use super::GlobalHugePool;
use super::bucket::{HUGE_POP_FIT_CAP, HUGE_SIZE_BUCKETS, huge_bucket_band, huge_bucket_index};
use mnemosyne_core::constants::SEGMENT_ALIGN;
use mnemosyne_core::types::Segment;
use themis::NumaNodeId;

impl GlobalHugePool {
    /// Pops a huge block segment from the pool that is at least `size` bytes, stealing if needed.
    ///
    /// The upward search is bounded by the `HUGE_POP_FIT_CAP`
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
            self.pop_fitting::<0>(size, numa_node, &|segment: *mut Segment| {
                (*segment).huge_mapping_bytes.get() >= size
            })
        }
    }

    /// As [`pop`](Self::pop), with the caller deciding whether a block from
    /// the request's own or a shorter bucket fits.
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
    /// called on a live segment under its band lock. It must not re-enter
    /// the stack or mutate links. It must accept every segment of at least
    /// `size` mapped bytes and none more than `SLACK` short of it.
    #[inline]
    pub(crate) unsafe fn pop_fitting<const SLACK: usize>(
        &self,
        size: usize,
        numa_node: NumaNodeId,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        const { assert!(SLACK == 0 || SLACK == SEGMENT_ALIGN) };
        // No cached block is longer than `MAX_CACHED_HUGE_SIZE`, and alignment
        // room lets a block fall short of `size` by at most `SEGMENT_ALIGN`.
        // Without this a larger request would walk the whole last bucket.
        if size > Self::MAX_CACHED_HUGE_SIZE + SLACK {
            return None;
        }
        let start_node = numa_bucket(numa_node);
        let bucket_idx = huge_bucket_index(size);

        // `pop_from_node` already early-returns on an empty node (its leading
        // `total_count == 0` check), so a redundant pre-load here would only
        // re-read the same atomic. Call it directly: local node first, then steal.
        // SAFETY: `pop_from_node` returns an exclusively-owned segment on
        // success, matching this function's ownership contract.
        if let Some(res) =
            unsafe { self.pop_from_node::<SLACK>(size, start_node, bucket_idx, fits) }
        {
            return Some(res);
        }

        let active_nodes = self
            .ever_pushed_nodes
            .value
            .load(core::sync::atomic::Ordering::Acquire);
        steal_from_masked(start_node, active_nodes, |other_node| {
            // SAFETY: `pop_from_node` returns an exclusively-owned segment on
            // success; this closure only chooses the NUMA node traversal order.
            unsafe { self.pop_from_node::<SLACK>(size, other_node, bucket_idx, fits) }
        })
    }

    #[inline]
    unsafe fn pop_from_node<const SLACK: usize>(
        &self,
        size: usize,
        node: usize,
        start_bucket: usize,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        let pool_node = &self.nodes[bucket_slot(node)];
        if pool_node
            .total_count
            .value
            .load(core::sync::atomic::Ordering::Relaxed)
            == 0
        {
            return None;
        }

        // A cached base saves at most one segment of rounding. For the
        // payload path every eligible length L thus satisfies L >= size - SLACK.
        // Search the exact bucket first, then shorter candidates in descending
        // order before over-provisioning. For strict pops SLACK = 0 so there
        // are no shorter buckets. The masks are hints, never proof of a fit.
        let minimum = size.saturating_sub(SLACK);
        let active = pool_node
            .ever_pushed_buckets
            .value
            .load(core::sync::atomic::Ordering::Acquire);
        // Each shift is in 0..usize::BITS even when the last live bucket
        // occupies the high bit. Keep both masks in absolute bucket indices.
        let through_start = usize::MAX >> (usize::BITS as usize - 1 - start_bucket);
        let first = if SLACK == 0 {
            start_bucket
        } else {
            huge_bucket_index(minimum)
        };
        let mut fitting = active & through_start & (usize::MAX << first);
        let mut larger = active & !through_start;
        while fitting != 0 || larger != 0 {
            let bucket_idx = if fitting != 0 {
                let idx = fitting.ilog2() as usize;
                fitting ^= 1usize << idx;
                idx
            } else {
                let idx = larger.trailing_zeros() as usize;
                larger &= larger - 1;
                idx
            };
            debug_assert!(bucket_idx < HUGE_SIZE_BUCKETS);
            // Fit cap: stop scanning once the bucket's smallest possible block
            // (its exclusive lower bound `2^(bucket_idx+13)` plus one byte)
            // would over-provision the request beyond `HUGE_POP_FIT_CAP ×`.
            // Buckets are monotonic in block size, so every higher bucket is
            // also inadmissible — no popping needed to know it cannot fit.
            // `saturating_mul` degrades to "no cap" for astronomically large
            // requests, which exceed `MAX_CACHED_HUGE_SIZE` and miss anyway.
            if bucket_idx > start_bucket
                && (1usize << (bucket_idx + 13)) >= size.saturating_mul(HUGE_POP_FIT_CAP)
            {
                break;
            }

            let bucket = &pool_node.buckets[bucket_idx];
            if bucket.count() == 0 {
                continue;
            }

            let popped = if bucket_idx <= start_bucket {
                // A lower bucket always prefers its upper band. Skip a
                // lower band only when even its largest block is too short.
                let bands = match huge_bucket_band(size, bucket_idx) {
                    HugeBucketBand::Lower => HugeBucketBand::ALL,
                    HugeBucketBand::Upper => [HugeBucketBand::Upper, HugeBucketBand::Lower],
                };
                bands.into_iter().find_map(|band| {
                    if band == HugeBucketBand::Lower
                        && huge_bucket_band(minimum, bucket_idx) == HugeBucketBand::Upper
                    {
                        return None;
                    }
                    // SAFETY: the mutation lock pins each candidate and the
                    // caller's predicate observes it without re-entering.
                    unsafe { bucket.pop_first_matching(band, fits) }
                })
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
                pool_node
                    .total_count
                    .value
                    .fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
                pool_node
                    .total_bytes
                    .value
                    .fetch_sub(block_size, core::sync::atomic::Ordering::Relaxed);
                return Some(segment);
            }
        }
        None
    }
}
