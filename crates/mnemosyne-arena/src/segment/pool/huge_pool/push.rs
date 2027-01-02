//! Admission path for the huge pool: [`GlobalHugePool::try_push`] returns a
//! free huge mapping to its NUMA-node size bucket when the advisory budgets
//! permit.

use super::super::node_huge_bucket::band_bit;
use super::super::numa_bucket::{bucket_index as numa_bucket, bucket_slot};
use super::GlobalHugePool;
use super::bucket::{huge_bucket_band, huge_bucket_index};
use mnemosyne_core::types::Segment;
use themis::NumaNodeId;

impl GlobalHugePool {
    /// Pushes a free huge block segment back to the pool if space permits.
    ///
    /// # Safety
    ///
    /// `segment` must point to a valid, initialized, and exclusive `Segment` structure
    /// representing a huge allocation.
    #[inline]
    pub unsafe fn try_push(&self, segment: *mut Segment, numa_node: NumaNodeId) -> bool {
        // SAFETY: by this function's contract `segment` is a valid, initialized,
        // exclusively-owned huge-allocation `Segment`, so reading its mapping
        // length is sound.
        let size = unsafe { (*segment).huge_mapping_bytes.get() };
        if size > Self::MAX_CACHED_HUGE_SIZE {
            return false;
        }

        let node_slot = bucket_slot(numa_bucket(numa_node));
        let bucket_idx = huge_bucket_index(size);
        let pool_node = &self.nodes[node_slot];
        let bucket = &pool_node.buckets[bucket_idx];
        let band = huge_bucket_band(size, bucket_idx);

        // Soft limit check, matching `NodeSegmentPool::try_push_retained`: the
        // count and byte readings are advisory, so concurrent pushers can both
        // pass this gate and overshoot the per-bucket budgets (and the node
        // totals below) by at most the number of racing pushers. A cache can
        // accept that bound; the alternative — holding a lock to atomically
        // check and push — is the contention this path exists to avoid.
        let retained_bytes = bucket.retained_bytes(band);
        if bucket.count() >= Self::MAX_CACHED_HUGE_BLOCKS
            || size > Self::MAX_CACHED_HUGE_BYTES_PER_BAND.saturating_sub(retained_bytes)
        {
            return false;
        }

        // Publish totals before `bucket.push_with` so the stack lock's Release
        // orders these increments before any concurrent `pop` or `purge`
        // observes the published band/node bit or subtracts them.
        pool_node
            .total_count
            .value
            .fetch_add(1, core::sync::atomic::Ordering::Release);
        pool_node
            .total_bytes
            .value
            .fetch_add(size, core::sync::atomic::Ordering::Relaxed);
        let node_bit = 1usize << node_slot;
        let bit = band_bit(bucket_idx, band);
        // SAFETY: by this function's contract, ownership of `segment`
        // transfers to the pool on a successful cache insertion.
        unsafe {
            bucket.push_with(segment, band, || {
                pool_node.mark_band_non_empty(
                    bucket_idx,
                    band,
                    bit,
                    &self.non_empty_nodes,
                    node_bit,
                );
            });
        }
        true
    }
}
