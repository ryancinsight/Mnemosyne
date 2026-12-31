use super::*;

#[test]
fn test_heap_allocation_and_free() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let layout = test_layout(32, 8);
        let block = heap.alloc(&token, layout).expect("heap allocation failed");
        let ptr = block.as_ptr();

        unsafe {
            ptr.write(42);
            assert_eq!(ptr.read(), 42);
        }

        heap.free(&mut token, block);
    });
}

#[test]
fn test_heap_realloc() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let layout = test_layout(16, 8);
        let block = heap.alloc(&token, layout).expect("heap allocation failed");
        let ptr = block.as_ptr();

        unsafe {
            ptr.write(99);
        }

        let new_block = heap
            .realloc(&mut token, block, layout, 32)
            .expect("heap realloc returned an error")
            .expect("heap realloc did not return a replacement block");
        let new_ptr = new_block.as_ptr();
        unsafe {
            assert_eq!(new_ptr.read(), 99);
        }

        heap.free_uninit(&mut token, new_block);
    });
}

#[test]
fn test_branded_heap_allocation_and_free() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let layout = test_layout(32, 8);
        let block = heap
            .alloc(&token, layout)
            .expect("branded allocation failed");
        let ptr = block.as_ptr();
        assert!(!ptr.is_null());
        unsafe {
            ptr.write(42);
            assert_eq!(ptr.read(), 42);
        }
        heap.free(&mut token, block);
    });
}

#[test]
fn test_branded_heap_realloc() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let layout = test_layout(16, 8);
        let block = heap
            .alloc(&token, layout)
            .expect("branded allocation failed");
        let ptr = block.as_ptr();
        unsafe {
            ptr.write(99);
        }
        let new_block = heap
            .realloc(&mut token, block, layout, 32)
            .expect("branded realloc returned an error")
            .expect("branded realloc did not return a replacement block");
        let new_ptr = new_block.as_ptr();
        unsafe {
            assert_eq!(new_ptr.read(), 99);
        }
        heap.free(&mut token, new_block);
    });
}

#[test]
fn test_branded_heap_realloc_zst_to_nonzero_skips_source_free() {
    struct Marker;

    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let before = heap.stats();
        let block = heap.alloc_init(&token, Marker).expect("ZST alloc failed");
        let after_zst_alloc = heap.stats();

        assert_eq!(
            after_zst_alloc.current_thread_live_allocations, before.current_thread_live_allocations,
            "ZST source construction must not create a live allocator block"
        );

        let new_block = heap
            .realloc(&mut token, block, Layout::new::<Marker>(), 16)
            .expect("ZST-to-nonzero realloc returned an error")
            .expect("ZST-to-nonzero realloc did not return a replacement block");
        let after_alloc = heap.stats();

        assert!(
            !new_block.as_ptr().is_null(),
            "realloc returned a null block"
        );
        assert!(
            after_alloc.current_thread_live_allocations
                > after_zst_alloc.current_thread_live_allocations,
            "nonzero destination must create a live allocator block"
        );

        heap.free_uninit(&mut token, new_block);
        let after_free = heap.stats();
        assert!(
            after_free.current_thread_live_allocations
                < after_alloc.current_thread_live_allocations,
            "free_uninit must release the nonzero destination block"
        );
    });
}

#[test]
fn test_branded_heap_realloc_zst_to_zero_drops_without_allocating() {
    ZST_DROP_COUNT.with(|c| c.set(0));
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let before = heap.stats();
        let block = heap
            .alloc_init(&token, ZstDrop)
            .expect("ZST alloc_init failed");

        let result = heap.realloc(&mut token, block, Layout::new::<ZstDrop>(), 0);
        let after = heap.stats();

        assert!(
            result
                .expect("ZST-to-zero realloc returned an unexpected error")
                .is_none(),
            "ZST-to-zero realloc must consume the block without a replacement"
        );
        assert_eq!(
            after.current_thread_live_allocations, before.current_thread_live_allocations,
            "ZST-to-zero realloc must not allocate or free a real block"
        );
        assert_eq!(
            ZST_DROP_COUNT.with(|c| c.get()),
            1,
            "ZST-to-zero realloc must drop the owned value exactly once"
        );
    });
}

#[test]
fn test_branded_heap_realloc_invalid_layout_returns_source_block() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let layout = test_layout(16, 8);
        let block = heap
            .alloc(&token, layout)
            .expect("source allocation for invalid realloc failed");
        unsafe { block.as_ptr().write(0x5A) };

        let error = match heap.realloc(&mut token, block, layout, usize::MAX) {
            Ok(_) => panic!("invalid realloc layout unexpectedly succeeded"),
            Err(error) => error,
        };
        assert_eq!(
            error.reason(),
            ReallocFailure::InvalidLayout {
                new_size: usize::MAX,
                alignment: 8,
            },
            "invalid realloc must report the rejected layout"
        );

        let source = error.into_block();
        assert_eq!(
            unsafe { source.as_ptr().read() },
            0x5A,
            "failed realloc must preserve the source allocation"
        );
        heap.free_uninit(&mut token, source);
    });
}

#[test]
fn test_branded_heap_realloc_rejects_oversized_source_layout() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let source_layout = test_layout(1, 1);
        let block = heap
            .alloc(&token, source_layout)
            .expect("source allocation for layout validation failed");
        unsafe { block.as_ptr().write(0xA5) };
        let usable_size = unsafe { mnemosyne_local::usable_size(block.as_ptr()) };
        let requested_size = usable_size
            .checked_add(1)
            .expect("allocator usable size must leave room for a test mismatch");
        let oversized_layout = test_layout(requested_size, source_layout.align());

        let error = match heap.realloc(&mut token, block, oversized_layout, requested_size) {
            Ok(_) => panic!("oversized source layout unexpectedly succeeded"),
            Err(error) => error,
        };
        assert_eq!(
            error.reason(),
            ReallocFailure::InvalidSourceLayout {
                requested_size,
                alignment: source_layout.align(),
                usable_size,
            },
            "realloc must report the source-layout capacity mismatch"
        );

        let source = error.into_block();
        assert_eq!(
            unsafe { source.as_ptr().read() },
            0xA5,
            "source bytes must survive source-layout rejection"
        );
        heap.free_uninit(&mut token, source);
    });
}

#[test]
fn test_branded_heap_generic_and_cast() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let layout = test_layout(32, 8);
        let block: BrandedBlock<'_, u8> = heap
            .alloc(&token, layout)
            .expect("branded allocation failed");

        // SAFETY: `block` is a freshly allocated 32-byte block with alignment
        // 8, so it is sized and aligned for `i32`; the `write` below
        // initializes a valid `i32` before `free` drops it as one (`i32` has
        // no drop glue, and the raw free path derives the deallocation from
        // the pointer's owning page, not from `T`).
        let casted: BrandedBlock<'_, i32> = unsafe { block.cast::<i32>() };
        let ptr = casted.as_ptr();
        assert!(!ptr.is_null());
        unsafe {
            ptr.write(123456);
            assert_eq!(ptr.read(), 123456);
        }

        // Free generic block
        heap.free(&mut token, casted);
    });
}

#[test]
fn test_branded_heap_free_drops_value() {
    let counter = AtomicUsize::new(0);
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let block = heap
            .alloc_init(&token, DropTracker(&counter))
            .expect("alloc_init failed");
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        heap.free(&mut token, block);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn test_branded_heap_alloc_init_zst_drops_without_allocating() {
    ZST_DROP_COUNT.with(|c| c.set(0));
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let before = heap.stats().current_thread_owned_segments;
        let block = heap
            .alloc_init(&token, ZstDrop)
            .expect("ZST alloc_init failed");
        assert_eq!(
            heap.stats().current_thread_owned_segments,
            before,
            "ZST alloc_init must not allocate a segment"
        );
        heap.free(&mut token, block);
        assert_eq!(ZST_DROP_COUNT.with(|c| c.get()), 1);
    });
}

/// `Heap::free` drops the value before releasing its block, so it carries the
/// same obligation as the container destructors: a panicking `T::drop` must not
/// strand the block.
#[test]
fn test_heap_free_returns_block_when_destructor_panics() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let before = heap.stats().current_thread_live_allocations;

        let block = heap
            .alloc_init(&token, PanicOnDrop(3))
            .expect("alloc_init failed");
        assert_eq!(
            heap.stats().current_thread_live_allocations,
            before + 1,
            "alloc_init must hand out exactly one live block"
        );

        assert!(
            catch_expected_panic(|| heap.free(&mut token, block)),
            "the value's destructor panic must propagate out of free"
        );

        assert_eq!(
            heap.stats().current_thread_live_allocations,
            before,
            "the block must return to the heap on the unwind path too"
        );
    });
}

#[test]
fn test_free_uninit_and_realloc_skip_reference_on_uninit_or_poisoned_bool() {
    use mnemosyne_core::policy::HardenedPolicy;

    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let block = heap.alloc(&token, Layout::new::<bool>()).expect("alloc");
        // SAFETY: storage is sized/aligned for `bool` and only passed to `free_uninit`.
        let uninit_bool = unsafe { block.cast::<bool>() };
        heap.free_uninit(&mut token, uninit_bool);

        let block = heap.alloc(&token, Layout::new::<bool>()).expect("alloc");
        // SAFETY: storage is sized/aligned for `bool` and grown without reading as `bool`.
        let uninit_bool = unsafe { block.cast::<bool>() };
        let grown = heap
            .realloc(&mut token, uninit_bool, Layout::new::<bool>(), 16)
            .expect("realloc ok")
            .expect("replacement block");
        heap.free_uninit(&mut token, grown);
    });

    scope::<HardenedPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let block = heap.alloc(&token, Layout::new::<bool>()).expect("alloc");
        // SAFETY: `HardenedPolicy` poisons fresh bytes with `0xAD` (invalid `bool`),
        // and `free_uninit` must never form `&bool`.
        let poisoned_bool = unsafe { block.cast::<bool>() };
        heap.free_uninit(&mut token, poisoned_bool);

        let block = heap.alloc(&token, Layout::new::<bool>()).expect("alloc");
        // SAFETY: same as above; `realloc` must inspect ownership without `&bool`.
        let poisoned_bool = unsafe { block.cast::<bool>() };
        let grown = heap
            .realloc(&mut token, poisoned_bool, Layout::new::<bool>(), 16)
            .expect("realloc ok")
            .expect("replacement block");
        heap.free_uninit(&mut token, grown);
    });
}

#[test]
fn test_free_uninit_skips_zst_and_empty_slice_dangling_blocks() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let before = heap.stats().current_thread_live_allocations;
        let zst = BrandedBox::new(&heap, &token, ())
            .expect("ZST box")
            .into_raw();
        heap.free_uninit(&mut token, zst);
        let empty = BrandedVec::<bool>::new(&heap)
            .into_boxed_slice(&mut token)
            .into_raw();
        heap.free_uninit(&mut token, empty);
        assert_eq!(heap.stats().current_thread_live_allocations, before);
    });
}

#[test]
fn test_raw_heap_hardened_free_preserves_canary_after_poison() {
    use mnemosyne_core::policy::{AllocPolicy, HardenedPolicy};
    use mnemosyne_core::types::{Block, Segment, locate_segment};

    scope::<HardenedPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let layout = test_layout(32, 8);
        let b1 = heap.alloc(&token, layout).expect("b1");
        let b2 = heap.alloc(&token, layout).expect("b2");
        let b1_ptr = b1.as_ptr();
        unsafe { core::ptr::write_bytes(b1_ptr, 0x55, 32) };
        heap.free_uninit(&mut token, b1);

        unsafe {
            let (segment, page_index) = locate_segment(b1_ptr);
            let cookie = Segment::cookie_for_dynamic(segment, true, page_index);
            assert!(
                Block::check_double_free(b1_ptr.cast(), cookie),
                "RawHeap hardened free must preserve backward-edge canary after poison"
            );
            assert_eq!(
                *b1_ptr.add(2 * core::mem::size_of::<Block>()),
                HardenedPolicy::POISON_FREE_BYTE
            );
        }
        heap.free_uninit(&mut token, b2);
    });
}

#[test]
fn test_raw_heap_reentrant_hardened_free_preserves_canary_after_poison() {
    use crate::raw_heap::RawHeap;
    use mnemosyne_core::policy::{AllocPolicy, HardenedPolicy};
    use mnemosyne_core::types::{Block, Segment, locate_page, locate_segment};

    let raw = RawHeap::<HardenedPolicy, MemoryBackendWrapper>::new();
    let layout = test_layout(32, 8);
    let p1 = raw.alloc(layout);
    let p2 = raw.alloc(layout);
    assert!(!p1.is_null() && !p2.is_null());

    // Overwrite user payload before triggering the re-entrant free path.
    unsafe { core::ptr::write_bytes(p1, 0x55, 32) };

    // Free `p1` while the re-entrancy gate is raised (`is_allocating == true`).
    // This routes through `RawHeap::free_owned`'s re-entrant branch onto
    // `page.thread_free` and must poison AND rewrite the backward-edge canary.
    raw.with_reentrant_gate(|| unsafe { raw.free_owned_unchecked(p1) });

    unsafe {
        let (segment, page_index) = locate_segment(p1);
        let page = locate_page(segment, page_index);
        let cookie = Segment::cookie_for_dynamic(segment, true, page_index);
        assert!(
            !(*page).thread_free.is_empty(),
            "re-entrant free must publish the block onto page.thread_free"
        );
        assert!(
            Block::check_double_free(p1.cast(), cookie),
            "re-entrant RawHeap hardened free must preserve backward-edge canary after poison"
        );
        assert_eq!(
            *p1.add(2 * core::mem::size_of::<Block>()),
            HardenedPolicy::POISON_FREE_BYTE
        );

        // Drain the re-entrant free via normal reclamation/allocation and release `p2`.
        raw.free_owned_unchecked(p2);
    }
    drop(raw);
}
