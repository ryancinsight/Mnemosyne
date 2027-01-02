//! Real backend mappings at logarithmic cache boundaries.
use mnemosyne_arena::{HasSegmentPool, allocate_large_or_huge_on_node, purge_segment_pool};
use mnemosyne_backend::{MemoryBackendWrapper as Backend, backend_memory_stats};
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, SEGMENT_ALIGN};
use themis::NumaNodeId;

fn trace() -> tracing::subscriber::DefaultGuard {
    tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_test_writer()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    )
}

static POOL: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn purge() {
    // SAFETY: this binary serializes all arena access and holds no live mappings here.
    unsafe { purge_segment_pool::<Backend>() };
}

#[test]
fn reuse_up_to_the_exact_payload_endpoint() {
    let _guard = POOL.lock().expect("exclusive cache");
    let _trace = trace();
    for node in [None, Some(NumaNodeId::ZERO)] {
        for factor in [2, 4, 8] {
            for alignment in [ALLOC_PAGE_BYTES, SEGMENT_ALIGN] {
                for decommit in [false, true] {
                    let boundary = factor * SEGMENT_ALIGN;
                    if boundary > SEGMENT_ALIGN + alignment {
                        let _case =
                            tracing::info_span!("mapping", ?node, boundary, alignment, decommit)
                                .entered();
                        check_boundary(boundary, alignment, node, decommit);
                    }
                }
            }
        }
    }
}

fn check_boundary(boundary: usize, alignment: usize, node: Option<NumaNodeId>, decommit: bool) {
    let pool = Backend::global_huge_pool();
    let allocate = |size| {
        let Some(allocation) =
            allocate_large_or_huge_on_node::<Backend>(size, alignment, node, decommit)
        else {
            panic!("allocation failed for {size} bytes aligned to {alignment}")
        };
        assert_eq!(allocation.as_ptr().addr() % alignment, 0);
        allocation
    };
    let (address, capacity, maps) = tracing::info_span!("arrange").in_scope(|| {
        purge();
        // Mapping length is exactly a bucket boundary. The real base uses
        // strictly less rounding room than the reserved full segment.
        let initial = boundary - SEGMENT_ALIGN - alignment;
        let first = allocate(initial);
        assert!(first.is_fresh());
        let address = first.as_ptr().addr();
        // SAFETY: the live exclusive owner retains its initialized header.
        let raw = unsafe { (*first.segment_ptr()).raw_alloc_ptr.addr() };
        let capacity = boundary - (address - raw);
        assert!(capacity > initial);
        let home = first.numa_node();
        assert!(first.release());
        assert_eq!(pool.retained_bytes(), boundary);
        // SAFETY: strict length lookup cannot take this shorter mapping.
        assert!(unsafe { pool.pop(boundary + 1, home) }.is_none());
        assert_eq!(pool.retained_blocks(), 1);
        (address, capacity, backend_memory_stats().map_calls)
    });
    let mut full = tracing::info_span!("act").in_scope(|| allocate(capacity));
    tracing::info_span!("assert").in_scope(|| {
        assert!(!full.is_fresh(), "a fitting cached mapping was skipped");
        assert_eq!(full.as_ptr().addr(), address);
        assert_eq!(backend_memory_stats().map_calls, maps);
        assert_eq!((pool.retained_blocks(), pool.retained_bytes()), (0, 0));
        let payload = full.zero_fill();
        payload[capacity - 1] = 0xA5;
        assert_eq!(payload[capacity - 1], 0xA5);
        assert!(full.release());
        let larger = allocate(capacity + 1);
        assert!(larger.is_fresh());
        assert_ne!(larger.as_ptr().addr(), address);
        assert_eq!(backend_memory_stats().map_calls, maps + 1);
        assert_eq!(
            (pool.retained_blocks(), pool.retained_bytes()),
            (1, boundary)
        );
        assert!(larger.release());
        purge();
        assert_eq!((pool.retained_blocks(), pool.retained_bytes()), (0, 0));
    });
}

#[test]
fn larger_mapping_on_an_aliasing_node_is_not_local() {
    let _guard = POOL.lock().expect("exclusive cache");
    let _trace = trace();
    let allocate = |size, node| {
        allocate_large_or_huge_on_node::<Backend>(size, ALLOC_PAGE_BYTES, Some(node), false)
            .expect("valid layout")
    };
    let previous = tracing::info_span!("arrange").in_scope(|| {
        purge();
        let larger = allocate(2 * SEGMENT_ALIGN, NumaNodeId::ZERO);
        let address = larger.as_ptr().addr();
        assert!(larger.release());
        address
    });
    let other = NumaNodeId::new(16);
    let local = tracing::info_span!("act").in_scope(|| allocate(ALLOC_PAGE_BYTES, other));
    tracing::info_span!("assert").in_scope(|| {
        assert!(local.is_fresh(), "a remote mapping was relabelled as local");
        assert_ne!(local.as_ptr().addr(), previous);
        assert_eq!(local.numa_node(), other);
        assert_eq!(Backend::global_huge_pool().retained_blocks(), 1);
        let same = allocate(ALLOC_PAGE_BYTES, NumaNodeId::ZERO);
        assert!(!same.is_fresh());
        assert_eq!(same.as_ptr().addr(), previous);
        assert!(same.release());
        assert!(local.release());
        purge();
    });
}
