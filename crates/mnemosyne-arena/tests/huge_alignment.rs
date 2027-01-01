//! End-to-end checks at logarithmic mapping boundaries.
use mnemosyne_arena::{
    HasSegmentPool, allocate_large_or_huge_with_freshness, current_numa_node,
    deallocate_large_or_huge, purge_segment_pool,
};
use mnemosyne_backend::{MemoryBackendWrapper, backend_memory_stats};
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, SEGMENT_ALIGN};
use mnemosyne_core::types::Segment;

#[test]
fn aligned_payload_reuses_lower_bucket_through_last_byte() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_test_writer()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    for factor in [2, 4, 8] {
        for alignment in [ALLOC_PAGE_BYTES, SEGMENT_ALIGN] {
            for decommit in [false, true] {
                let boundary = factor * SEGMENT_ALIGN;
                let _case = tracing::info_span!("mapping", boundary, alignment, decommit).entered();
                // A full segment of padding is reserved but strictly less is
                // consumed. Thus the exact payload endpoint ALWAYS pushes the
                // next conservative layout past the power-of-two boundary.
                if boundary > SEGMENT_ALIGN + alignment {
                    check_boundary(boundary, alignment, decommit);
                }
            }
        }
    }
}

fn check_boundary(boundary: usize, alignment: usize, decommit: bool) {
    let pool = MemoryBackendWrapper::global_huge_pool();
    let allocate = |size| {
        // SAFETY: positive sizes, power-of-two alignments through SEGMENT_ALIGN.
        // Every successful allocation is released once via the same backend.
        let (ptr, fresh) = unsafe {
            allocate_large_or_huge_with_freshness::<MemoryBackendWrapper>(size, alignment, decommit)
        };
        assert!(!ptr.is_null());
        assert_eq!(ptr.addr() % alignment, 0);
        (ptr, fresh)
    };
    let release = |ptr| {
        // SAFETY: each call consumes a live pointer from allocate, using its metadata slot.
        assert!(unsafe {
            deallocate_large_or_huge::<MemoryBackendWrapper>(ptr, core::ptr::null_mut())
        });
    };
    let (first, capacity, maps) = tracing::info_span!("arrange").in_scope(|| {
        let initial = boundary - SEGMENT_ALIGN - alignment;
        let (first, fresh) = allocate(initial);
        assert!(fresh);
        // SAFETY: the live allocation has an initialized segment back-pointer
        // immediately before its payload. Read it only before returning the block.
        let raw = unsafe { (**first.cast::<*mut Segment>().sub(1)).raw_alloc_ptr.addr() };
        let capacity = boundary - (first.addr() - raw);
        assert!(capacity > initial);
        release(first);
        assert_eq!(pool.retained_bytes(), boundary);
        // SAFETY: strict length lookup cannot take this shorter mapping.
        assert!(unsafe { pool.pop(boundary + 1, current_numa_node()) }.is_none());
        assert_eq!(pool.retained_blocks(), 1);
        (first, capacity, backend_memory_stats().map_calls)
    });
    let (full, fresh) = tracing::info_span!("act").in_scope(|| allocate(capacity));
    tracing::info_span!("assert").in_scope(|| {
        assert!(!fresh, "a fitting cached mapping was skipped");
        assert_eq!(full, first);
        assert_eq!(backend_memory_stats().map_calls, maps);
        assert_eq!((pool.retained_blocks(), pool.retained_bytes()), (0, 0));
        // SAFETY: the entire admitted payload must be writable, including any
        // pages previously decommitted by the first allocation.
        unsafe {
            full.write_bytes(0xA5, capacity);
            assert_eq!(full.add(capacity - 1).read(), 0xA5);
        }
        release(full);
        let (larger, fresh) = allocate(capacity + 1);
        assert!(fresh);
        assert_ne!(larger, first);
        assert_eq!(backend_memory_stats().map_calls, maps + 1);
        assert_eq!(
            (pool.retained_blocks(), pool.retained_bytes()),
            (1, boundary)
        );
        release(larger);
        // SAFETY: this single-test process has no live arena allocations.
        unsafe { purge_segment_pool::<MemoryBackendWrapper>() };
        assert_eq!((pool.retained_blocks(), pool.retained_bytes()), (0, 0));
    });
}
