use core::alloc::Layout;
use mnemosyne_backend::MemoryBackendWrapper;
use mnemosyne_core::StandardPolicy;
use mnemosyne_heap::scope;

static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn test_layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size, align)
        .expect("heap integration test layout must use a nonzero power-of-two alignment")
}

#[test]
fn test_multi_heap_basic() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let layout = test_layout(32, 8);
        let block = heap.alloc(&token, layout).expect("heap allocation failed");
        let ptr = block.as_ptr();
        unsafe { ptr.write(123) };
        assert_eq!(unsafe { ptr.read() }, 123);

        let block = heap
            .realloc(&mut token, block, layout, 64)
            .expect("heap realloc returned an error")
            .expect("heap realloc did not return a replacement block");
        assert_eq!(unsafe { block.as_ptr().read() }, 123);

        heap.free_uninit(&mut token, block);
    });
}

#[test]
// `mnemosyne_local::options::get_env_var_stack` returns `None` under
// `cfg(miri)` by design — Miri cannot execute the platform environment FFI — so
// the allocator keeps its documented defaults and an env-var override is
// unobservable here. Retention itself stays covered under Miri by
// `test_programmatic_options_configure`, which drives `max_retained_segments: 0`
// through `set_options`; only the env delivery path is skipped.
#[cfg_attr(miri, ignore = "env-var overrides are invisible under cfg(miri)")]
fn test_runtime_options_override_default_retention() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use mnemosyne_arena::HasSegmentPool;

    // Reset options to default
    mnemosyne_local::internal::reset_options_for_testing();

    // 1. Force the option to 0 via env var
    // SAFETY: nextest runs each test in its own process and `TEST_LOCK`
    // serializes the env-mutating tests within this binary, so no other
    // thread reads or writes the environment concurrently.
    unsafe { std::env::set_var("MNEMOSYNE_MAX_RETAINED_SEGMENTS", "0") };

    let pool = <MemoryBackendWrapper as HasSegmentPool>::global_segment_pool();
    unsafe {
        mnemosyne_arena::purge_segment_pool::<MemoryBackendWrapper>();
    }
    let initial_retained = pool.retained_count();

    // Do an allocation via Heap to trigger options parsing and then drop it.
    {
        scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
            let layout = test_layout(32, 8);
            let block = heap.alloc(&token, layout).expect("heap allocation failed");
            heap.free_uninit(&mut token, block);
        });
    }

    let final_retained = pool.retained_count();
    // Since MAX_RETAINED_SEGMENTS is 0, the segment from the heap should have been deallocated
    // and not pushed into the pool, so retained count must stay equal to the initial_retained.
    assert_eq!(final_retained, initial_retained);

    // Reset options again to defaults
    mnemosyne_local::internal::reset_options_for_testing();
    // SAFETY: same single-threaded-environment argument as `set_var` above
    // (per-test process under nextest plus `TEST_LOCK` serialization).
    unsafe { std::env::remove_var("MNEMOSYNE_MAX_RETAINED_SEGMENTS") };
}

#[test]
fn multi_heap_isolates_allocation_streams() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap1, mut token1| {
        scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap2, mut token2| {
            let layout = test_layout(32, 8);
            let block1 = heap1
                .alloc(&token1, layout)
                .expect("heap1 allocation failed");
            let block2 = heap2
                .alloc(&token2, layout)
                .expect("heap2 allocation failed");
            let ptr1 = block1.as_ptr();
            let ptr2 = block2.as_ptr();

            assert_ne!(ptr1, ptr2);

            unsafe {
                ptr1.write(111);
                ptr2.write(222);

                assert_eq!(ptr1.read(), 111);
                assert_eq!(ptr2.read(), 222);
            }

            heap1.free_uninit(&mut token1, block1);
            heap2.free_uninit(&mut token2, block2);
        });
    });
}

#[test]
fn multi_heap_release_does_not_touch_other_heaps() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use mnemosyne_arena::HasSegmentPool;

    // Reset options for testing
    mnemosyne_local::internal::reset_options_for_testing();
    // Allow up to 10 retained segments so dropping the heap caches its segment
    mnemosyne_core::options::set_options(mnemosyne_core::options::MnemosyneOptions {
        max_retained_segments: 10,
        purge_cadence: core::time::Duration::ZERO,
        enable_hugepage_hint: true,
    });
    mnemosyne_local::internal::mark_options_initialized();

    let pool = <MemoryBackendWrapper as HasSegmentPool>::global_segment_pool();
    unsafe {
        mnemosyne_arena::purge_segment_pool::<MemoryBackendWrapper>();
    }
    let initial_retained = pool.retained_count();

    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap2, mut token2| {
        let layout = test_layout(32, 8);
        let block2 = heap2
            .alloc(&token2, layout)
            .expect("heap2 allocation failed");
        unsafe {
            block2.as_ptr().write(77);
        }

        scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap1, mut token1| {
            let block1 = heap1
                .alloc(&token1, layout)
                .expect("heap1 allocation failed");
            unsafe {
                block1.as_ptr().write(55);
            }
            heap1.free_uninit(&mut token1, block1);
        });

        // Dropping heap1 with 0 live allocations causes its segment to be returned to the global pool.
        // Retained segments should increase.
        let retained_after_heap1 = pool.retained_count();
        assert!(
            retained_after_heap1 > initial_retained,
            "Segment from heap1 should have been returned to global pool"
        );

        // Verify heap2 is completely untouched and block2 is still valid.
        assert_eq!(unsafe { block2.as_ptr().read() }, 77);

        heap2.free_uninit(&mut token2, block2);
    });

    mnemosyne_local::internal::reset_options_for_testing();
}

#[test]
fn test_programmatic_options_configure() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use mnemosyne_arena::HasSegmentPool;

    mnemosyne_local::internal::reset_options_for_testing();

    // Retrieve default options
    let default_options = mnemosyne_core::options::get_options();
    assert_eq!(default_options.max_retained_segments, 1024);

    // Set retained segment limit to 0
    mnemosyne_core::options::set_options(mnemosyne_core::options::MnemosyneOptions {
        max_retained_segments: 0,
        ..default_options
    });
    mnemosyne_local::internal::mark_options_initialized();

    let active_options = mnemosyne_core::options::get_options();
    assert_eq!(active_options.max_retained_segments, 0);

    // Allocate and free to verify segment retention is bounded by 0
    let pool = <MemoryBackendWrapper as HasSegmentPool>::global_segment_pool();
    unsafe {
        mnemosyne_arena::purge_segment_pool::<MemoryBackendWrapper>();
    }
    let initial_retained = pool.retained_count();

    {
        scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
            let layout = test_layout(32, 8);
            let block = heap.alloc(&token, layout).expect("heap allocation failed");
            heap.free_uninit(&mut token, block);
        });
    }

    let final_retained = pool.retained_count();
    assert_eq!(final_retained, initial_retained);

    // Reset options
    mnemosyne_local::internal::reset_options_for_testing();
}

#[test]
fn overaligned_small_heap_blocks_use_pooled_size_classes() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        for alignment in [32, 64, 128, 4096] {
            let layout = test_layout(64, alignment);
            let first = heap.alloc(&token, layout).expect("first aligned block");
            assert_eq!(first.as_ptr().align_offset(alignment), 0);
            // SAFETY: This is a live block from this heap.
            let usable = unsafe { mnemosyne_local::usable_size(first.as_ptr()) };
            assert_eq!(usable, 64.max(alignment));
            let before = mnemosyne_backend::backend_memory_stats().map_calls;
            let second = heap.alloc(&token, layout).expect("second aligned block");
            let after = mnemosyne_backend::backend_memory_stats().map_calls;
            assert_eq!(after, before, "alignment {alignment}");
            heap.free_uninit(&mut token, second);
            heap.free_uninit(&mut token, first);
        }

        let layout = test_layout(64, 128);
        let block = heap.alloc(&token, layout).expect("aligned source");
        let original = block.as_ptr();
        // SAFETY: Initialize the prefix of this live block before reallocating it.
        unsafe { original.write_bytes(0x5a, layout.size()) };
        let grown = heap
            .realloc(&mut token, block, layout, 96)
            .expect("grow within class")
            .expect("nonzero reallocation");
        assert_eq!(grown.as_ptr(), original);
        let grown_layout = test_layout(96, 128);
        let moved = heap
            .realloc(&mut token, grown, grown_layout, 129)
            .expect("grow beyond class")
            .expect("nonzero reallocation");
        assert_ne!(moved.as_ptr(), original);
        assert_eq!(moved.as_ptr().align_offset(128), 0);
        // SAFETY: Both reallocations preserved the initialized 64-byte prefix.
        let prefix = unsafe { core::slice::from_raw_parts(moved.as_ptr(), layout.size()) };
        assert_eq!(prefix, &[0x5a; 64]);
        heap.free_uninit(&mut token, moved);
    });
}

#[test]
fn heap_huge_usable_size_grow_stays_within_committed_range() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let layout = test_layout(100_000, 16);
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let block = heap.alloc(&token, layout).expect("standard huge alloc");
        let usable = unsafe { mnemosyne_local::usable_size(block.as_ptr()) };
        let grown = heap
            .realloc(&mut token, block, layout, usable)
            .expect("standard huge realloc")
            .expect("nonzero");
        unsafe { core::ptr::write_bytes(grown.as_ptr(), 0xAB, usable) };
        heap.free_uninit(&mut token, grown);
    });
    scope::<mnemosyne_core::policy::SecurePolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let block = heap.alloc(&token, layout).expect("secure huge alloc");
        let usable = unsafe { mnemosyne_local::usable_size(block.as_ptr()) };
        let grown = heap
            .realloc(&mut token, block, layout, usable)
            .expect("secure huge realloc")
            .expect("nonzero");
        unsafe { core::ptr::write_bytes(grown.as_ptr(), 0xCD, usable) };
        heap.free_uninit(&mut token, grown);
    });
}
