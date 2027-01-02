//! Reclamation path for the huge pool: [`GlobalHugePool::purge`] drains every
//! NUMA-node bucket and releases the retained mappings to the OS through the
//! allocating backend.

use super::super::node_huge_bucket::{HUGE_BUCKET_BANDS, HugeBucketBand};
use super::super::numa_bucket::{NUMA_BUCKETS, bucket_slot};
use super::GlobalHugePool;
use super::bucket::HUGE_SIZE_BUCKETS;

impl GlobalHugePool {
    /// Purges all cached huge blocks and releases them to the OS.
    ///
    /// # Safety
    ///
    /// The caller must ensure that the backend `B` is valid and that no threads
    /// are concurrently accessing the purged memory or segment pointers.
    pub unsafe fn purge<B: mnemosyne_core::MemoryBackend>(&self) {
        // SAFETY: Same pool and backend contract.
        unsafe { self.purge_counted::<B>() };
    }

    pub(crate) unsafe fn purge_counted<B: mnemosyne_core::MemoryBackend>(&self) -> usize {
        const ALL_NODES_MASK: usize = usize::MAX >> (usize::BITS as usize - NUMA_BUCKETS);
        const TOTAL_BANDS: usize = HUGE_SIZE_BUCKETS * HUGE_BUCKET_BANDS;
        const ALL_BANDS_MASK: usize = usize::MAX >> (usize::BITS as usize - TOTAL_BANDS);
        let mut released_bytes = 0usize;
        let mut active_nodes = self
            .non_empty_nodes
            .value
            .load(core::sync::atomic::Ordering::Acquire)
            & ALL_NODES_MASK;
        while active_nodes != 0 {
            let node_slot = bucket_slot(active_nodes.trailing_zeros() as usize);
            active_nodes &= active_nodes - 1;
            let node_bit = 1usize << node_slot;
            let pool_node = &self.nodes[node_slot];
            let mut active_bands = pool_node
                .non_empty_bands
                .value
                .load(core::sync::atomic::Ordering::Acquire)
                & ALL_BANDS_MASK;
            while active_bands != 0 {
                let abs_band = active_bands.trailing_zeros() as usize;
                active_bands &= active_bands - 1;
                let bucket_idx = abs_band / HUGE_BUCKET_BANDS;
                let band = HugeBucketBand::from_index(abs_band % HUGE_BUCKET_BANDS);
                let bit = 1usize << abs_band;
                let bucket = &pool_node.buckets[bucket_idx];
                let (mut head, count, _bytes) = bucket.take_band_with(band, || {
                    pool_node.mark_band_empty(
                        bucket_idx,
                        band,
                        bit,
                        &self.non_empty_nodes,
                        node_bit,
                    );
                });
                if count == 0 {
                    continue;
                }
                let mut band_released_count = 0usize;
                let mut band_released_bytes = 0usize;
                while !head.is_null() {
                    // SAFETY: `head` is a segment detached from this band by
                    // `take_band_with` and is no longer reachable by any other
                    // thread (the caller guarantees no concurrent access during
                    // purge), so it is exclusively owned here. `next` is
                    // captured before releasing the mapping; if `unmap` refuses,
                    // the mapping was re-registered and is re-pushed instead of
                    // leaked.
                    let next = unsafe {
                        let next = (*head)
                            .next_free_segment
                            .load(core::sync::atomic::Ordering::Relaxed);
                        let raw_ptr = (*head).raw_alloc_ptr;
                        let block_size = (*head).huge_mapping_bytes.get();
                        if crate::mapping::unmap::<B>(raw_ptr, block_size) {
                            released_bytes = released_bytes.saturating_add(block_size);
                            band_released_count += 1;
                            band_released_bytes = band_released_bytes.saturating_add(block_size);
                        } else {
                            (*head).next_free_segment.store(
                                core::ptr::null_mut(),
                                core::sync::atomic::Ordering::Relaxed,
                            );
                            bucket.push_with(head, band, || {
                                pool_node.mark_band_non_empty(
                                    bucket_idx,
                                    band,
                                    bit,
                                    &self.non_empty_nodes,
                                    node_bit,
                                );
                            });
                        }
                        next
                    };
                    head = next;
                }
                if band_released_count > 0 {
                    pool_node
                        .total_count
                        .value
                        .fetch_sub(band_released_count, core::sync::atomic::Ordering::Relaxed);
                    pool_node
                        .total_bytes
                        .value
                        .fetch_sub(band_released_bytes, core::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        released_bytes
    }

    #[cfg(test)]
    pub(crate) fn check_and_repush_bucket(&self, node: usize, bucket_idx: usize, max_bytes: usize) {
        use super::super::node_huge_bucket::band_bit;
        let node_slot = bucket_slot(node);
        let node_bit = 1usize << node_slot;
        let pool_node = &self.nodes[node_slot];
        let bucket = &pool_node.buckets[bucket_idx];
        for band in HugeBucketBand::ALL {
            let bit = band_bit(bucket_idx, band);
            let (mut head, _count, bytes) = bucket.take_band_with(band, || {
                pool_node.mark_band_empty(bucket_idx, band, bit, &self.non_empty_nodes, node_bit);
            });
            assert!(bytes <= max_bytes, "detached bytes drifted: {bytes}");
            while !head.is_null() {
                // SAFETY: detached exclusively by `take_band_with`.
                let next = unsafe {
                    let next = (*head)
                        .next_free_segment
                        .load(core::sync::atomic::Ordering::Relaxed);
                    (*head)
                        .next_free_segment
                        .store(core::ptr::null_mut(), core::sync::atomic::Ordering::Relaxed);
                    next
                };
                // SAFETY: re-pushing detached segment into its original band.
                unsafe {
                    bucket.push_with(head, band, || {
                        pool_node.mark_band_non_empty(
                            bucket_idx,
                            band,
                            bit,
                            &self.non_empty_nodes,
                            node_bit,
                        );
                    });
                }
                head = next;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn assert_bucket_bytes_within(
        &self,
        node: usize,
        bucket_idx: usize,
        max_bytes: usize,
    ) {
        use super::super::node_huge_bucket::HugeBucketBand;
        let bucket = &self.nodes[bucket_slot(node)].buckets[bucket_idx];
        for band in HugeBucketBand::ALL {
            let bytes = bucket.retained_bytes(band);
            assert!(
                bytes <= max_bytes,
                "band retained_bytes underflowed or drifted: {bytes}"
            );
        }
    }
}
