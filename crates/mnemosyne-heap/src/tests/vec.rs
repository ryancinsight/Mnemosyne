use super::*;

#[test]
fn test_branded_vec_growth_and_drop() {
    let counter = AtomicUsize::new(0);
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let mut vec = BrandedVec::new(&heap);
        assert!(vec.is_empty());
        assert_eq!(vec.len(), 0);
        assert_eq!(vec.capacity(), 0);

        // Push elements to trigger growth. The index rides along so a pop can
        // be identified: `DropTracker` alone is indistinguishable from every
        // other element.
        for index in 0..10 {
            vec.push(&mut token, (index, DropTracker(&counter)))
                .expect("branded vector growth push failed");
        }
        assert_eq!(vec.len(), 10);
        assert!(vec.capacity() >= 10);

        // Pop half of the elements. Which element comes back is the contract:
        // `is_some` passed on a vector that popped the wrong element or the
        // same one twice, and the drop counter below cannot see either.
        for expected in (5..10).rev() {
            let popped = vec.pop().expect("a vector of ten must yield five pops");
            assert_eq!(
                popped.0, expected,
                "pop must return elements in reverse push order"
            );
            drop(popped);
        }
        assert_eq!(vec.len(), 5);
        assert_eq!(counter.load(Ordering::SeqCst), 5); // 5 popped elements dropped

        // Drop vec, remainder should drop
        drop(vec);
        assert_eq!(counter.load(Ordering::SeqCst), 10); // all 10 elements dropped
    });
}

#[test]
fn test_branded_vec_reserve_overflow_preserves_state() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let mut vec = BrandedVec::new(&heap);
        vec.push(&mut token, 41_u32)
            .expect("first vector push failed");
        vec.push(&mut token, 42_u32)
            .expect("second vector push failed");

        let ptr = vec.as_slice().as_ptr();
        let capacity = vec.capacity();
        assert!(
            vec.reserve(&mut token, usize::MAX).is_err(),
            "reserve overflow must return an error"
        );
        assert_eq!(vec.as_slice(), &[41, 42]);
        assert_eq!(vec.as_slice().as_ptr(), ptr);
        assert_eq!(vec.capacity(), capacity);
    });
}

#[test]
fn test_branded_vec_zst_uses_sentinel_capacity_and_drops_elements() {
    ZST_DROP_COUNT.with(|c| c.set(0));
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let before = heap.stats().current_thread_owned_segments;
        let mut vec =
            BrandedVec::with_capacity(&heap, &token, 8).expect("ZST vector construction failed");
        assert_eq!(vec.capacity(), usize::MAX);
        assert_eq!(
            heap.stats().current_thread_owned_segments,
            before,
            "ZST vector capacity must not allocate a segment"
        );

        for _ in 0..4 {
            vec.push(&mut token, ZstDrop).expect("ZST push failed");
        }
        assert_eq!(vec.len(), 4);
        drop(vec.pop());
        assert_eq!(ZST_DROP_COUNT.with(|c| c.get()), 1);
        drop(vec);
        assert_eq!(ZST_DROP_COUNT.with(|c| c.get()), 4);
    });
}

#[test]
fn test_branded_vec_new_zst_preserves_capacity_invariant() {
    ZST_DROP_COUNT.with(|c| c.set(0));
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let before = heap.stats().current_thread_owned_segments;
        let mut vec = BrandedVec::new(&heap);

        assert_eq!(
            vec.capacity(),
            usize::MAX,
            "ZST vector constructed with new must use sentinel capacity"
        );
        vec.push(&mut token, ZstDrop).expect("ZST push failed");
        assert_eq!(vec.len(), 1);
        assert!(
            vec.len() <= vec.capacity(),
            "successful push must preserve len <= capacity"
        );
        assert_eq!(
            heap.stats().current_thread_owned_segments,
            before,
            "ZST vector constructed with new must not allocate a segment"
        );

        drop(vec);
        assert_eq!(ZST_DROP_COUNT.with(|c| c.get()), 1);
    });
}

#[test]
fn test_branded_vec_into_boxed_slice_shrinks_storage_to_len() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let mut vec = BrandedVec::with_capacity(&heap, &token, 1024)
            .expect("oversized vector allocation failed");
        vec.push(&mut token, 0xCAFE_BABEu64)
            .expect("push into preallocated vector failed");

        let before_usable = unsafe { mnemosyne_local::usable_size(vec.ptr.as_ptr() as *mut u8) };
        let boxed_slice = vec.into_boxed_slice(&mut token);
        let after_usable =
            unsafe { mnemosyne_local::usable_size(boxed_slice.ptr.as_ptr() as *mut u8) };

        assert_eq!(boxed_slice.len(), 1);
        assert_eq!(boxed_slice[0], 0xCAFE_BABE);
        assert!(
            after_usable <= before_usable,
            "boxed slice conversion must not increase usable storage from {before_usable}, got {after_usable}"
        );
    });
}

#[test]
fn test_branded_vec_from_boxed_slice_transitions() {
    let counter = std::sync::atomic::AtomicUsize::new(0);
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        // Sized types test
        let mut vec = BrandedVec::new(&heap);
        vec.push(&mut token, DropTracker(&counter))
            .expect("first sized vector push before boxed-slice transition failed");
        vec.push(&mut token, DropTracker(&counter))
            .expect("second sized vector push before boxed-slice transition failed");

        let boxed = vec.into_boxed_slice(&mut token);
        assert_eq!(boxed.len(), 2);
        assert_eq!(counter.load(Ordering::SeqCst), 0);

        let vec_recovered = BrandedVec::from_boxed_slice(boxed);
        assert_eq!(vec_recovered.len(), 2);
        assert_eq!(counter.load(Ordering::SeqCst), 0);

        drop(vec_recovered);
        assert_eq!(counter.load(Ordering::SeqCst), 2);

        // ZST test
        let mut zst_vec = BrandedVec::new(&heap);
        zst_vec
            .push(&mut token, ())
            .expect("first ZST vector push before boxed-slice transition failed");
        zst_vec
            .push(&mut token, ())
            .expect("second ZST vector push before boxed-slice transition failed");

        let zst_boxed = zst_vec.into_boxed_slice(&mut token);
        assert_eq!(zst_boxed.len(), 2);

        let zst_vec_recovered = BrandedVec::from_boxed_slice(zst_boxed);
        assert_eq!(zst_vec_recovered.len(), 2);
        assert_eq!(zst_vec_recovered.capacity(), usize::MAX);
    });
}

#[test]
fn test_branded_vec_in_place_shrink() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        // Minor shrink (within 50% threshold): should shrink in-place
        let mut vec_minor = BrandedVec::with_capacity(&heap, &token, 4)
            .expect("minor-shrink vector allocation failed");
        vec_minor
            .push(&mut token, 42)
            .expect("minor-shrink first push failed");
        vec_minor
            .push(&mut token, 43)
            .expect("minor-shrink second push failed");
        vec_minor
            .push(&mut token, 44)
            .expect("minor-shrink third push failed");

        let orig_ptr_minor = vec_minor.as_slice().as_ptr();
        assert_eq!(vec_minor.capacity(), 4);

        // Shrink minor vector capacity from 4 to 3 (new_size 12 >= 16 / 2)
        vec_minor
            .shrink_to_fit(&mut token)
            .expect("minor in-place shrink_to_fit failed");
        assert_eq!(vec_minor.len(), 3);
        assert_eq!(vec_minor.capacity(), 3);
        assert_eq!(vec_minor.as_slice().as_ptr(), orig_ptr_minor);

        // Major shrink (below 50% threshold): should copy & free to release memory
        let mut vec_major = BrandedVec::with_capacity(&heap, &token, 10)
            .expect("major-shrink vector allocation failed");
        vec_major
            .push(&mut token, 100)
            .expect("major-shrink first push failed");
        vec_major
            .push(&mut token, 101)
            .expect("major-shrink second push failed");

        let orig_ptr_major = vec_major.as_slice().as_ptr();
        assert_eq!(vec_major.capacity(), 10);

        // Shrink major vector capacity from 10 to 2 (new_size 8 < 40 / 2)
        vec_major
            .shrink_to_fit(&mut token)
            .expect("major copy-shrink shrink_to_fit failed");
        assert_eq!(vec_major.len(), 2);
        assert_eq!(vec_major.capacity(), 2);
        assert_ne!(vec_major.as_slice().as_ptr(), orig_ptr_major);

        // Similar minor shrink check for into_boxed_slice
        let mut vec_slice = BrandedVec::with_capacity(&heap, &token, 4)
            .expect("boxed-slice shrink vector allocation failed");
        vec_slice
            .push(&mut token, 200)
            .expect("boxed-slice shrink first push failed");
        vec_slice
            .push(&mut token, 201)
            .expect("boxed-slice shrink second push failed");
        vec_slice
            .push(&mut token, 202)
            .expect("boxed-slice shrink third push failed");

        let orig_ptr_slice = vec_slice.as_slice().as_ptr();
        let boxed_slice = vec_slice.into_boxed_slice(&mut token);
        assert_eq!(boxed_slice.len(), 3);
        assert_eq!((*boxed_slice).as_ptr(), orig_ptr_slice);
    });
}

#[test]
fn test_branded_vec_extensions() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let mut vec = BrandedVec::new(&heap);
        assert_eq!(vec.len(), 0);

        // Test extend
        vec.extend(&mut token, std::vec![10, 20, 30])
            .expect("branded vector extend failed");
        assert_eq!(vec.len(), 3);
        assert_eq!(vec[0], 10);
        assert_eq!(vec[1], 20);
        assert_eq!(vec[2], 30);

        // Test extend_from_slice
        vec.extend_from_slice(&mut token, &[40, 50])
            .expect("branded vector extend_from_slice failed");
        assert_eq!(vec.len(), 5);
        assert_eq!(vec[3], 40);
        assert_eq!(vec[4], 50);

        // Test resize (grow)
        vec.resize(&mut token, 7, 99)
            .expect("branded vector grow resize failed");
        assert_eq!(vec.len(), 7);
        assert_eq!(vec[5], 99);
        assert_eq!(vec[6], 99);

        // Test resize (shrink)
        vec.resize(&mut token, 4, 99)
            .expect("branded vector shrink resize failed");
        assert_eq!(vec.len(), 4);
        assert_eq!(vec[0], 10);
        assert_eq!(vec[1], 20);
        assert_eq!(vec[2], 30);
        assert_eq!(vec[3], 40);
    });
}

/// As for `BrandedBox`: the buffer must return to the heap even when an
/// element's destructor unwinds out of the slice drop glue. Exactly one
/// panicking element, because a second would panic during the first's unwind
/// and abort.
#[test]
fn test_branded_vec_frees_buffer_when_element_destructor_panics() {
    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        let before = heap.stats().current_thread_live_allocations;

        let mut vec = BrandedVec::new(&heap);
        vec.push(&mut token, PanicOnDrop(2))
            .expect("branded vector push failed");
        assert_eq!(
            heap.stats().current_thread_live_allocations,
            before + 1,
            "the vector must hold exactly one live buffer"
        );

        assert!(
            catch_expected_panic(move || drop(vec)),
            "the element destructor's panic must propagate"
        );

        assert_eq!(
            heap.stats().current_thread_live_allocations,
            before,
            "the buffer must return to the heap on the unwind path too"
        );
    });
}

#[test]
fn test_branded_vec_resize_moves_final_element_and_handles_zst_and_clone_panic() {
    use core::sync::atomic::{AtomicUsize, Ordering};

    struct CountClone<'a> {
        id: usize,
        clones: &'a AtomicUsize,
        drops: &'a AtomicUsize,
        panic_on_clone: Option<usize>,
    }

    impl Clone for CountClone<'_> {
        fn clone(&self) -> Self {
            let count = self.clones.fetch_add(1, Ordering::Relaxed) + 1;
            assert!(self.panic_on_clone != Some(count), "clone failure");
            Self {
                id: self.id,
                clones: self.clones,
                drops: self.drops,
                panic_on_clone: self.panic_on_clone,
            }
        }
    }

    impl Drop for CountClone<'_> {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    static Z_CLONES: AtomicUsize = AtomicUsize::new(0);
    static Z_DROPS: AtomicUsize = AtomicUsize::new(0);

    struct ZstCount;

    const _: () = assert!(core::mem::size_of::<ZstCount>() == 0);

    impl Clone for ZstCount {
        fn clone(&self) -> Self {
            Z_CLONES.fetch_add(1, Ordering::Relaxed);
            Self
        }
    }

    impl Drop for ZstCount {
        fn drop(&mut self) {
            Z_DROPS.fetch_add(1, Ordering::Relaxed);
        }
    }

    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        // Resize by 1 should move `value` with zero clones.
        let clones = AtomicUsize::new(0);
        let drops = AtomicUsize::new(0);
        {
            let mut vec = BrandedVec::new(&heap);
            vec.resize(
                &mut token,
                1,
                CountClone {
                    id: 7,
                    clones: &clones,
                    drops: &drops,
                    panic_on_clone: None,
                },
            )
            .expect("resize by 1");
            assert_eq!(vec.len(), 1);
            assert_eq!(vec[0].id, 7);
            assert_eq!(clones.load(Ordering::Relaxed), 0);

            // Resize by 3 more clones twice and moves once.
            vec.resize(
                &mut token,
                4,
                CountClone {
                    id: 9,
                    clones: &clones,
                    drops: &drops,
                    panic_on_clone: None,
                },
            )
            .expect("resize by 3");
            assert_eq!(vec.len(), 4);
            assert_eq!(clones.load(Ordering::Relaxed), 2);

            let duplicate = vec.clone_in(&mut token).expect("clone_in");
            assert_eq!(duplicate.len(), 4);
            assert_eq!(clones.load(Ordering::Relaxed), 6);
        }
        assert_eq!(drops.load(Ordering::Relaxed), 8);

        // Panic mid-extend_from_slice leaves initialized prefix intact with no leak/double-drop.
        let p_clones = AtomicUsize::new(0);
        let p_drops = AtomicUsize::new(0);
        {
            let src = [
                CountClone {
                    id: 1,
                    clones: &p_clones,
                    drops: &p_drops,
                    panic_on_clone: Some(2),
                },
                CountClone {
                    id: 2,
                    clones: &p_clones,
                    drops: &p_drops,
                    panic_on_clone: Some(2),
                },
            ];
            let mut vec = BrandedVec::new(&heap);
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = vec.extend_from_slice(&mut token, &src);
            }))
            .is_err();
            assert!(panicked);
            assert_eq!(vec.len(), 1);
            assert_eq!(vec[0].id, 1);
        }
        // 2 src items + 1 cloned item before panic.
        assert_eq!(p_drops.load(Ordering::Relaxed), 3);

        // ZST extend_from_slice, resize, and clone_in preserve clone/drop accounting.
        Z_CLONES.store(0, Ordering::Relaxed);
        Z_DROPS.store(0, Ordering::Relaxed);
        let mut zvec = BrandedVec::new(&heap);
        let zsrc = [ZstCount, ZstCount];
        zvec.extend_from_slice(&mut token, &zsrc)
            .expect("zst extend_from_slice");
        zvec.resize(&mut token, 5, ZstCount).expect("zst resize");
        let zcloned = zvec.clone_in(&mut token).expect("zst clone_in");
        assert_eq!(zvec.len(), 5);
        assert_eq!(zcloned.len(), 5);
        assert_eq!(Z_CLONES.load(Ordering::Relaxed), 2 + 2 + 5);
        drop(zvec);
        drop(zcloned);
        drop(zsrc);
        assert_eq!(Z_DROPS.load(Ordering::Relaxed), 12);
    });
}

#[test]
fn test_branded_vec_resize_and_clone_in_panic_and_zst_overflow() {
    use core::sync::atomic::{AtomicUsize, Ordering};

    struct CountClone<'a> {
        id: usize,
        clones: &'a AtomicUsize,
        drops: &'a AtomicUsize,
        panic_on_clone: Option<usize>,
    }

    impl Clone for CountClone<'_> {
        fn clone(&self) -> Self {
            let count = self.clones.fetch_add(1, Ordering::Relaxed) + 1;
            assert!(self.panic_on_clone != Some(count), "clone failure");
            Self {
                id: self.id,
                clones: self.clones,
                drops: self.drops,
                panic_on_clone: self.panic_on_clone,
            }
        }
    }

    impl Drop for CountClone<'_> {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    static Z_CLONES: AtomicUsize = AtomicUsize::new(0);
    static Z_DROPS: AtomicUsize = AtomicUsize::new(0);
    static Z_PANIC_AT: AtomicUsize = AtomicUsize::new(usize::MAX);

    struct ZstPanic;

    const _: () = assert!(core::mem::size_of::<ZstPanic>() == 0);

    impl Clone for ZstPanic {
        fn clone(&self) -> Self {
            let count = Z_CLONES.fetch_add(1, Ordering::Relaxed) + 1;
            assert!(
                Z_PANIC_AT.load(Ordering::Relaxed) != count,
                "zst clone failure"
            );
            Self
        }
    }

    impl Drop for ZstPanic {
        fn drop(&mut self) {
            Z_DROPS.fetch_add(1, Ordering::Relaxed);
        }
    }

    scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
        // Non-ZST resize panic leaves already-written prefix valid and drops `value`.
        let r_clones = AtomicUsize::new(0);
        let r_drops = AtomicUsize::new(0);
        {
            let mut vec = BrandedVec::new(&heap);
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = vec.resize(
                    &mut token,
                    4,
                    CountClone {
                        id: 5,
                        clones: &r_clones,
                        drops: &r_drops,
                        panic_on_clone: Some(2),
                    },
                );
            }))
            .is_err();
            assert!(panicked);
            assert_eq!(vec.len(), 1);
            assert_eq!(vec[0].id, 5);
        }
        // 1 completed clone + 1 moved-and-dropped `value` on unwind.
        assert_eq!(r_drops.load(Ordering::Relaxed), 2);

        // Non-ZST clone_in panic drops partial `new_vec` cleanly.
        let c_clones = AtomicUsize::new(0);
        let c_drops = AtomicUsize::new(0);
        {
            let mut src = BrandedVec::new(&heap);
            for id in 0..3 {
                assert!(
                    src.push(
                        &mut token,
                        CountClone {
                            id,
                            clones: &c_clones,
                            drops: &c_drops,
                            panic_on_clone: Some(2),
                        },
                    )
                    .is_ok(),
                    "src push"
                );
            }
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = src.clone_in(&mut token);
            }))
            .is_err();
            assert!(panicked);
            assert_eq!(c_drops.load(Ordering::Relaxed), 1);
            assert_eq!(src.len(), 3);
        }
        assert_eq!(c_drops.load(Ordering::Relaxed), 4);

        // ZST extend_from_slice / resize / clone_in panic-on-clone accounting.
        Z_CLONES.store(0, Ordering::Relaxed);
        Z_DROPS.store(0, Ordering::Relaxed);
        Z_PANIC_AT.store(2, Ordering::Relaxed);
        {
            let mut zvec = BrandedVec::new(&heap);
            let zsrc = [ZstPanic, ZstPanic];
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = zvec.extend_from_slice(&mut token, &zsrc);
            }))
            .is_err();
            assert!(panicked);
            assert_eq!(zvec.len(), 1);
            drop(zsrc);
        }
        // 2 src + 1 completed clone.
        assert_eq!(Z_DROPS.load(Ordering::Relaxed), 3);

        Z_CLONES.store(0, Ordering::Relaxed);
        Z_DROPS.store(0, Ordering::Relaxed);
        Z_PANIC_AT.store(2, Ordering::Relaxed);
        {
            let mut zvec = BrandedVec::new(&heap);
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = zvec.resize(&mut token, 4, ZstPanic);
            }))
            .is_err();
            assert!(panicked);
            assert_eq!(zvec.len(), 1);
        }
        // 1 completed clone + 1 original `value` dropped on unwind.
        assert_eq!(Z_DROPS.load(Ordering::Relaxed), 2);

        Z_CLONES.store(0, Ordering::Relaxed);
        Z_DROPS.store(0, Ordering::Relaxed);
        Z_PANIC_AT.store(usize::MAX, Ordering::Relaxed);
        {
            let mut zsrc = BrandedVec::new(&heap);
            zsrc.resize(&mut token, 3, ZstPanic).expect("zst seed");
            Z_CLONES.store(0, Ordering::Relaxed);
            Z_PANIC_AT.store(2, Ordering::Relaxed);
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = zsrc.clone_in(&mut token);
            }))
            .is_err();
            assert!(panicked);
            assert_eq!(Z_DROPS.load(Ordering::Relaxed), 1);
        }
        assert_eq!(Z_DROPS.load(Ordering::Relaxed), 4);

        // ZST overflow at len == usize::MAX: reserve(0) succeeds, reserve(1)/insert/extend_from_slice fail.
        let mut zfull: BrandedVec<'_, '_, (), StandardPolicy, MemoryBackendWrapper> =
            BrandedVec::new(&heap);
        zfull.len = usize::MAX;
        assert!(zfull.reserve(&mut token, 0).is_ok());
        assert!(zfull.reserve(&mut token, 1).is_err());
        assert!(zfull.insert(&mut token, 0, ()).is_err());
        assert!(zfull.extend_from_slice(&mut token, &[()]).is_err());
        zfull.len = 0;
    });
}
