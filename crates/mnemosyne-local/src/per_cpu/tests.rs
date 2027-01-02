use super::state::NUM_CPU_SLOTS;
use super::types::{PerCpuCache, PerCpuCacheHandle};
use core::sync::atomic::Ordering;
use std::sync::Barrier;
use std::thread;

#[test]
fn cache_handle_allocates_storage_on_first_access() {
    let handle = PerCpuCacheHandle::new();
    assert!(handle.try_get().is_none());
    let table: &PerCpuCache = &handle;
    assert!(core::ptr::from_ref(table).is_aligned());
    assert_eq!(table.slots.len(), NUM_CPU_SLOTS);
    assert!(core::ptr::eq(table, handle.try_get().expect("published")));
    for slot in &table.slots {
        assert!(core::ptr::from_ref(slot).is_aligned());
        for block in slot.blocks.iter().flatten() {
            assert!(block.load(Ordering::Relaxed).is_null());
        }
    }
}

#[test]
fn concurrent_first_access_shares_one_table() {
    const WORKERS: usize = if cfg!(miri) { 2 } else { 8 };
    let handle = PerCpuCacheHandle::default();
    let start = Barrier::new(WORKERS);
    thread::scope(|scope| {
        let workers = core::array::from_fn::<_, WORKERS, _>(|i| {
            let (start, handle) = (&start, &handle);
            scope.spawn(move || {
                start.wait();
                let table: &PerCpuCache = handle;
                let cell = &table.slots[i].blocks[0][0];
                assert!(
                    cell.swap(core::ptr::dangling_mut(), Ordering::Relaxed)
                        .is_null()
                );
                table
            })
        });
        for worker in workers {
            assert!(core::ptr::eq(worker.join().expect("initializer"), &*handle));
        }
    });
    for slot in &handle.slots[..WORKERS] {
        assert!(!slot.blocks[0][0].load(Ordering::Relaxed).is_null());
    }
}

#[test]
fn every_occupancy_pattern_claims_only_the_first_hole() {
    use super::ops::{Insert, try_insert};
    use core::sync::atomic::AtomicPtr;

    let mut markers = [0_u8; 9];
    let ptr = markers.as_mut_ptr();
    for occupied in 0_u8..=u8::MAX {
        let mut expected: [*mut u8; 8] = core::array::from_fn(|i| {
            if occupied & (1 << i) == 0 {
                core::ptr::null_mut()
            } else {
                ptr.wrapping_add(i + 1)
            }
        });
        let entries = expected.map(AtomicPtr::new);
        let outcome = if let Some(hole) = expected.iter_mut().find(|entry| entry.is_null()) {
            *hole = ptr;
            Insert::Stored
        } else {
            Insert::Full
        };
        assert_eq!(try_insert(&entries, ptr), outcome);
        assert_eq!(entries.map(AtomicPtr::into_inner), expected);
    }
}
