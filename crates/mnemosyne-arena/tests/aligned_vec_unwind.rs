use mnemosyne::counting::{AllocationDelta, CountingAllocator, measure, snapshot};
use mnemosyne_arena::AlignedVec;
use std::alloc::System;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

// A distinct size isolates the test buffer from any small panic-payload allocation.
const BUFFER_LEN: usize = 32_789;

#[global_allocator]
static ALLOCATOR: CountingAllocator<System> = CountingAllocator::new(System);

struct ObserveDrop<'a> {
    during_callback: &'a Cell<AllocationDelta>,
    during_drop: &'a Cell<AllocationDelta>,
}

impl ObserveDrop<'_> {
    fn stop(&self) -> u8 {
        self.during_callback.set(snapshot());
        panic!("stop construction");
    }
}

impl Drop for ObserveDrop<'_> {
    fn drop(&mut self) {
        self.during_drop.set(snapshot());
    }
}

#[test]
fn from_fn_releases_the_buffer_before_dropping_the_unwinding_callback() {
    let during_callback = Cell::new(AllocationDelta::default());
    let during_drop = Cell::new(AllocationDelta::default());

    let ((before, result), _delta) = measure(|| {
        let before = snapshot();
        let observer = ObserveDrop {
            during_callback: &during_callback,
            during_drop: &during_drop,
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            AlignedVec::from_fn(BUFFER_LEN, move |_| observer.stop())
        }));
        (before, result)
    });

    assert!(result.is_err());

    let at_callback = during_callback.get();
    let at_drop = during_drop.get();

    // The `AlignedVec` backing buffer was live when the callback ran...
    assert!(
        at_callback
            .bytes_allocated
            .wrapping_sub(before.bytes_allocated)
            >= BUFFER_LEN,
        "buffer must be allocated before invoking the callback"
    );
    assert_eq!(
        at_callback
            .bytes_deallocated
            .wrapping_sub(before.bytes_deallocated),
        0,
        "buffer must still be live during the callback"
    );

    // ...and was already released before `observer`'s Drop ran during unwind.
    assert!(
        at_drop
            .bytes_deallocated
            .wrapping_sub(at_callback.bytes_deallocated)
            >= BUFFER_LEN,
        "buffer must be deallocated before dropping the unwinding callback"
    );
}
