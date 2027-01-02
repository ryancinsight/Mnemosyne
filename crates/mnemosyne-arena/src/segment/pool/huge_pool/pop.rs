//! Retrieval path for the huge pool: [`GlobalHugePool::pop`] serves a request
//! from the local NUMA node first and then steals, bounded by the
//! over-provision cap. Fit checks and removal share one band lock.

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
            self.lookup::<0, false>(size, numa_node, &|segment: *mut Segment| {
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
        // SAFETY: payload lookup can recover at most the reserved alignment slack.
        unsafe { self.lookup::<SEGMENT_ALIGN, false>(size, numa_node, fits) }
    }

    /// Pops a cached huge segment strictly from `numa_node`'s bucket without
    /// stealing from remote nodes.
    ///
    /// # Safety
    ///
    /// As in [`Self::pop_fitting`], except `fits` must also reject mappings
    /// on other nodes sharing this NUMA bucket, regardless of length.
    #[inline]
    pub(crate) unsafe fn pop_fitting_on_node(
        &self,
        size: usize,
        numa_node: NumaNodeId,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        // SAFETY: enforce the node predicate even on longer mappings.
        unsafe { self.lookup::<SEGMENT_ALIGN, true>(size, numa_node, fits) }
    }

    #[inline]
    unsafe fn lookup<const SLACK: usize, const LOCAL: bool>(
        &self,
        size: usize,
        numa_node: NumaNodeId,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        if size > Self::MAX_CACHED_HUGE_SIZE + SLACK {
            return None;
        }
        let start_node = numa_bucket(numa_node);
        let start_bucket = huge_bucket_index(size);
        // A known base saves at most one segment of alignment padding. Both
        // mapping lengths are page multiples, so rounding preserves this bound.
        // Strict byte requests admit no shortfall and skip all lower buckets.
        let first = huge_bucket_index(size.saturating_sub(SLACK));
        let eligible = usize::MAX << (first * HUGE_BUCKET_BANDS);
        let probe = |node| {
            // SAFETY: the caller supplies the fit predicate for this request.
            // A successful unlink transfers exclusive ownership exactly once.
            unsafe { self.pop_from_node::<LOCAL>(size, node, start_bucket, eligible, fits) }
        };
        let local = probe(start_node);
        if LOCAL || local.is_some() {
            return local;
        }
        let active_nodes = self
            .non_empty_nodes
            .value
            .load(core::sync::atomic::Ordering::Acquire);
        steal_from_masked(start_node, active_nodes, probe)
    }

    #[inline]
    unsafe fn pop_from_node<const LOCAL: bool>(
        &self,
        size: usize,
        node: usize,
        start_bucket: usize,
        eligible: usize,
        fits: &impl Fn(*mut Segment) -> bool,
    ) -> Option<*mut Segment> {
        let node_slot = bucket_slot(node);
        let node_bit = 1usize << node_slot;
        let pool_node = &self.nodes[node_slot];
        let bands = pool_node
            .non_empty_bands
            .value
            .load(core::sync::atomic::Ordering::Acquire)
            & eligible;
        if bands == 0 {
            return None;
        }
        let take = |index: usize, band: HugeBucketBand| {
            let bucket = &pool_node.buckets[index];
            let bit = band_bit(index, band);
            let drained = || pool_node.mark_band_empty(bit, &self.non_empty_nodes, node_bit);
            // NUMA buckets can alias. Only unconstrained lookup may infer
            // a fit from a strictly larger bucket without inspecting its head.
            let segment = if !LOCAL && index > start_bucket {
                bucket.pop_head_with(band, drained)
            } else {
                // SAFETY: fits reads a live segment under this band's lock.
                unsafe { bucket.pop_first_matching_with(band, fits, drained) }
            }?;
            // SAFETY: the unlink under the lock returned exclusive ownership.
            Some(unsafe { Self::finish_pop(pool_node, segment) })
        };
        let shift = start_bucket * HUGE_BUCKET_BANDS;
        let mut candidate_bands = bands >> shift;

        // 1. Probe the request's own bucket first, checking only bands marked
        //    non-empty in `non_empty_bands`.
        let exact_band_bits = candidate_bands & ((1usize << HUGE_BUCKET_BANDS) - 1);
        if exact_band_bits != 0 {
            let (own, other) = match huge_bucket_band(size, start_bucket) {
                HugeBucketBand::Lower => (HugeBucketBand::Lower, HugeBucketBand::Upper),
                HugeBucketBand::Upper => (HugeBucketBand::Upper, HugeBucketBand::Lower),
            };
            for band in [own, other] {
                if (exact_band_bits & (1usize << band.index())) == 0 {
                    continue;
                }
                if let Some(segment) = take(start_bucket, band) {
                    return Some(segment);
                }
            }
        }

        // 2. Probe eligible shorter bands from largest to smallest. Only
        // the actual payload address proves a cached mapping fits.
        let mut lower = bands & ((1usize << shift) - 1);
        while lower != 0 {
            let bit = lower.ilog2() as usize;
            lower ^= 1usize << bit;
            let band = HugeBucketBand::from_index(bit % HUGE_BUCKET_BANDS);
            if let Some(segment) = take(bit / HUGE_BUCKET_BANDS, band) {
                return Some(segment);
            }
        }

        // 3. Scan only non-empty bands in higher buckets within the fit cap.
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
            if let Some(segment) = take(bucket_idx, band) {
                return Some(segment);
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
