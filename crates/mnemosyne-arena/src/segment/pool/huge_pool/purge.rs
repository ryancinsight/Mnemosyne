//! Reclamation path for the huge pool: [`GlobalHugePool::purge`] drains every
//! NUMA-node bucket and releases the retained mappings to the OS through the
//! allocating backend.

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
        const ALL_BUCKETS_MASK: usize = usize::MAX >> (usize::BITS as usize - HUGE_SIZE_BUCKETS);
        let mut released_bytes = 0usize;
        let mut active_nodes = self
            .ever_pushed_nodes
            .value
            .load(core::sync::atomic::Ordering::Acquire)
            & ALL_NODES_MASK;
        while active_nodes != 0 {
            let node = active_nodes.trailing_zeros() as usize;
            active_nodes &= active_nodes - 1;
            let pool_node = &self.nodes[bucket_slot(node)];
            if pool_node
                .total_count
                .value
                .load(core::sync::atomic::Ordering::Acquire)
                == 0
            {
                continue;
            }
            let mut active_buckets = pool_node
                .ever_pushed_buckets
                .value
                .load(core::sync::atomic::Ordering::Acquire)
                & ALL_BUCKETS_MASK;
            while active_buckets != 0 {
                let bucket_idx = active_buckets.trailing_zeros() as usize;
                active_buckets &= active_buckets - 1;
                let bucket = &pool_node.buckets[bucket_idx];
                if bucket.count() == 0 {
                    continue;
                }
                let mut bucket_released_count = 0usize;
                let mut bucket_released_bytes = 0usize;
                for (band, (mut head, count, _bytes)) in
                    super::super::node_huge_bucket::HugeBucketBand::ALL
                        .into_iter()
                        .zip(bucket.take_all())
                {
                    if count == 0 {
                        continue;
                    }
                    while !head.is_null() {
                        // SAFETY: `head` is a segment detached from this bucket by
                        // `take_all` and is no longer reachable by any other thread
                        // (the caller guarantees no concurrent access during purge),
                        // so it is exclusively owned here. `next` is captured before
                        // releasing the mapping; if `unmap` refuses, the mapping was
                        // re-registered and is re-pushed instead of leaked.
                        let next = unsafe {
                            let next = (*head)
                                .next_free_segment
                                .load(core::sync::atomic::Ordering::Relaxed);
                            let raw_ptr = (*head).raw_alloc_ptr;
                            let block_size = (*head).huge_mapping_bytes.get();
                            if crate::mapping::unmap::<B>(raw_ptr, block_size) {
                                released_bytes = released_bytes.saturating_add(block_size);
                                bucket_released_count += 1;
                                bucket_released_bytes =
                                    bucket_released_bytes.saturating_add(block_size);
                            } else {
                                (*head).next_free_segment.store(
                                    core::ptr::null_mut(),
                                    core::sync::atomic::Ordering::Relaxed,
                                );
                                bucket.push(head, band);
                            }
                            next
                        };
                        head = next;
                    }
                }
                if bucket_released_count > 0 {
                    pool_node
                        .total_count
                        .value
                        .fetch_sub(bucket_released_count, core::sync::atomic::Ordering::Relaxed);
                    pool_node
                        .total_bytes
                        .value
                        .fetch_sub(bucket_released_bytes, core::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        released_bytes
    }

    #[cfg(test)]
    pub(crate) fn check_and_repush_bucket(&self, node: usize, bucket_idx: usize, max_bytes: usize) {
        use super::super::node_huge_bucket::HugeBucketBand;
        let bucket = &self.nodes[bucket_slot(node)].buckets[bucket_idx];
        for (band, (mut head, _count, bytes)) in
            HugeBucketBand::ALL.into_iter().zip(bucket.take_all())
        {
            assert!(bytes <= max_bytes, "detached bytes drifted: {bytes}");
            while !head.is_null() {
                // SAFETY: detached exclusively by `take_all`.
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
                unsafe { bucket.push(head, band) };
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
