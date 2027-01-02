//! Retrieval path for the huge pool: [`GlobalHugePool::pop`] serves a request
//! from the local NUMA node first and then steals, bounded by the
//! over-provision cap, walking undersized bucket heads and restoring rejects
//! in a single splice.

use super::super::node_huge_bucket::{HUGE_BUCKET_BANDS, HugeBucketBand, band_bit};
use super::super::numa_bucket::{bucket_index as numa_bucket, bucket_slot, steal_from_masked};
use super::GlobalHugePool;
use super::bucket::{HUGE_POP_FIT_CAP, HUGE_SIZE_BUCKETS, huge_bucket_band, huge_bucket_index};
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
            self.pop_fitting(size, numa_node, &|segment: *mut Segment| {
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
        // No cached block is longer than `MAX_CACHED_HUGE_SIZE`, and alignment
        // room lets a block fall short of `size` by at most `SEGMENT_ALIGN`.
        // Without this a larger request would walk the whole last bucket.
        if size > Self::MAX_CACHED_HUGE_SIZE + SEGMENT_ALIGN {
            return None;
        }
        let start_node = numa_bucket(numa_node);
        let bucket_idx = huge_bucket_index(size);

        // `pop_from_node` early-returns on an empty node/suffix via a single
        // `non_empty_bands` Acquire load. Local node first, then steal only
        // from currently non-empty remote nodes.
        // SAFETY: `pop_from_node` returns an exclusively-owned segment on
        // success, matching this function's ownership contract.
        if let Some(res) = unsafe { self.pop_from_node(size, start_node, bucket_idx, fits) } {
            return Some(res);
        }

        let active_nodes = self
            .non_empty_nodes
            .value
            .load(core::sync::atomic::Ordering::Acquire);
        steal_from_masked(start_node, active_nodes, |other_node| {
            // SAFETY: `pop_from_node` returns an exclusively-owned segment on
            // success; this closure only chooses the NUMA node traversal order.
            unsafe { self.pop_from_node(size, other_node, bucket_idx, fits) }
        })
    }

    /// Pops a cached huge segment strictly from `numa_node`'s bucket without
    /// stealing from remote nodes.
    ///
    /// # Safety
    ///
    /// Same ownership contract as [`Self::pop_fitting`].
    #[inline]
    pub(crate) unsafe fn pop_fitting_on_node(
        &self,
        size: usize,
        numa_node: NumaNodeId,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        if size > Self::MAX_CACHED_HUGE_SIZE + SEGMENT_ALIGN {
            return None;
        }
        // SAFETY: `pop_from_node` returns an exclusively-owned segment on
        // success, matching this function's ownership contract.
        unsafe { self.pop_from_node(size, numa_bucket(numa_node), huge_bucket_index(size), fits) }
    }

    #[inline]
    unsafe fn pop_from_node(
        &self,
        size: usize,
        node: usize,
        start_bucket: usize,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        let node_slot = bucket_slot(node);
        let node_bit = 1usize << node_slot;
        let pool_node = &self.nodes[node_slot];

        let mut candidate_bands = pool_node
            .non_empty_bands
            .value
            .load(core::sync::atomic::Ordering::Acquire)
            >> (start_bucket * HUGE_BUCKET_BANDS);
        if candidate_bands == 0 {
            return None;
        }

        // 1. Probe the request's own bucket first, checking only bands marked
        //    non-empty in `non_empty_bands`.
        let exact_band_bits = candidate_bands & ((1usize << HUGE_BUCKET_BANDS) - 1);
        if exact_band_bits != 0 {
            let bucket = &pool_node.buckets[start_bucket];
            let (own, other) = match huge_bucket_band(size, start_bucket) {
                HugeBucketBand::Lower => (HugeBucketBand::Lower, HugeBucketBand::Upper),
                HugeBucketBand::Upper => (HugeBucketBand::Upper, HugeBucketBand::Lower),
            };
            for band in [own, other] {
                if (exact_band_bits & (1usize << band.index())) == 0 {
                    continue;
                }
                let bit = band_bit(start_bucket, band);
                // SAFETY: bounded pop-and-repush unlinks the first matching
                // segment and updates band/node bits via `active_mask_lock`.
                if let Some(segment) = unsafe {
                    bucket.pop_first_matching_with(
                        band,
                        fits,
                        || {
                            pool_node.mark_band_non_empty(
                                start_bucket,
                                band,
                                bit,
                                &self.non_empty_nodes,
                                node_bit,
                            );
                        },
                        || {
                            pool_node.mark_band_empty(
                                start_bucket,
                                band,
                                bit,
                                &self.non_empty_nodes,
                                node_bit,
                            );
                        },
                    )
                } {
                    // SAFETY: `segment` was popped exclusively by `pop_first_matching_with`.
                    return Some(unsafe { Self::finish_pop(pool_node, segment) });
                }
            }
        }

        // 2. Scan only non-empty bands in higher buckets within the fit cap.
        candidate_bands >>= HUGE_BUCKET_BANDS;
        let base_band = (start_bucket + 1) * HUGE_BUCKET_BANDS;
        while candidate_bands != 0 {
            let rel_band = candidate_bands.trailing_zeros() as usize;
            candidate_bands &= candidate_bands - 1;
            let abs_band = base_band + rel_band;
            let bucket_idx = abs_band / HUGE_BUCKET_BANDS;
            if bucket_idx >= HUGE_SIZE_BUCKETS {
                break;
            }
            // Fit cap: stop scanning once the bucket's smallest possible block
            // (its exclusive lower bound `2^(bucket_idx+13)` plus one byte)
            // would over-provision the request beyond `HUGE_POP_FIT_CAP ×`.
            if (1usize << (bucket_idx + 13)) >= size.saturating_mul(HUGE_POP_FIT_CAP) {
                break;
            }
            let band = HugeBucketBand::from_index(abs_band % HUGE_BUCKET_BANDS);
            let bit = 1usize << abs_band;
            let bucket = &pool_node.buckets[bucket_idx];
            if let Some(segment) = bucket.pop_head_with(band, || {
                pool_node.mark_band_empty(bucket_idx, band, bit, &self.non_empty_nodes, node_bit);
            }) {
                // SAFETY: `segment` was popped exclusively above.
                return Some(unsafe { Self::finish_pop(pool_node, segment) });
            }
        }
        None
    }

    #[inline(always)]
    unsafe fn finish_pop(pool_node: &super::NodeHugePool, segment: *mut Segment) -> *mut Segment {
        // SAFETY: the pop transferred exclusive ownership of `segment` to this
        // caller, so reading its `huge_mapping_bytes` is sound.
        let block_size = unsafe { (*segment).huge_mapping_bytes.get() };
        pool_node
            .total_count
            .value
            .fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
        pool_node
            .total_bytes
            .value
            .fetch_sub(block_size, core::sync::atomic::Ordering::Relaxed);
        segment
    }
}
