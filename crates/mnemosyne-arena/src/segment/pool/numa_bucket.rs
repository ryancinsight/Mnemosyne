use themis::NumaNodeId;

pub(crate) const NUMA_BUCKETS: usize = 16;
const _: () = assert!(NUMA_BUCKETS.is_power_of_two());

/// Slot of `node` in a `[_; NUMA_BUCKETS]` array.
///
/// Every node index already comes from [`bucket_index`] or
/// [`steal_from`], so the mask changes no value; it lets the compiler drop
/// the bounds-check panic that `nodes[node]` would otherwise keep on the
/// allocation path, where unwinding out of `GlobalAlloc` is undefined.
#[inline(always)]
pub(crate) const fn bucket_slot(node: usize) -> usize {
    node & (NUMA_BUCKETS - 1)
}

#[inline(always)]
pub(crate) fn bucket_index(node: NumaNodeId) -> usize {
    node.bucket_index::<NUMA_BUCKETS>().index()
}

#[inline]
pub(crate) fn steal_from<T>(
    start_node: usize,
    mut pop_from_node: impl FnMut(usize) -> Option<T>,
) -> Option<T> {
    let start = themis::NumaBucketIndex::<NUMA_BUCKETS>::new(start_node);
    for offset in 1..NUMA_BUCKETS {
        if let Some(value) = pop_from_node(start.wrapping_add(offset).index()) {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steal_from_visits_every_nonlocal_bucket_once_in_wrap_order() {
        let mut visited = Vec::new();
        let result: Option<()> = steal_from(14, |node| {
            visited.push(node);
            None
        });

        assert!(result.is_none());
        assert_eq!(
            visited,
            vec![15, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]
        );
    }

    #[test]
    fn steal_from_stops_on_first_hit() {
        let mut visited = Vec::new();
        let result = steal_from(2, |node| {
            visited.push(node);
            (node == 5).then_some(node)
        });

        assert_eq!(result, Some(5));
        assert_eq!(visited, vec![3, 4, 5]);
    }

    #[test]
    fn bucket_index_wraps_node_ids_into_the_fixed_bucket_count() {
        assert_eq!(bucket_index(NumaNodeId::new(0)), 0);
        assert_eq!(bucket_index(NumaNodeId::new(15)), 15);
        assert_eq!(bucket_index(NumaNodeId::new(19)), 3);
    }
}
