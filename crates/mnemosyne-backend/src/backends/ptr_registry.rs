//! Shared bounded lock-free pointer registry for GPU driver-backed backends.
//!
//! Tracks live driver allocations in a fixed-size open-addressed table so
//! deallocation routes back to the matching driver free entry point without
//! heap allocation or host-allocator fallback.

use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

/// Fixed-capacity lock-free table of live pointers.
///
/// `CAP` must be a non-zero power of two (checked at compile time when
/// constructing or hashing into the registry).
pub(crate) struct BoundedPtrRegistry<const CAP: usize> {
    slots: [AtomicPtr<u8>; CAP],
    count: AtomicUsize,
}

impl<const CAP: usize> BoundedPtrRegistry<CAP> {
    const CHECK_CAP: () = assert!(CAP > 0 && CAP.is_power_of_two());

    /// Creates an empty registry with all slots free.
    #[inline]
    #[must_use]
    pub(crate) const fn new() -> Self {
        let () = Self::CHECK_CAP;
        Self {
            slots: [const { AtomicPtr::new(core::ptr::null_mut()) }; CAP],
            count: AtomicUsize::new(0),
        }
    }

    #[inline(always)]
    fn slot_index(ptr: *mut u8) -> usize {
        let addr = ptr.addr();
        ((addr >> 21) ^ (addr >> 12)) & (CAP - 1)
    }

    /// Approximate number of live pointers currently tracked in this registry.
    #[inline]
    #[must_use]
    pub(crate) fn live_allocations(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    /// Maximum number of concurrent live pointers this registry can track.
    #[inline]
    #[must_use]
    pub(crate) const fn capacity(&self) -> usize {
        CAP
    }

    /// Records `ptr` in this registry. Returns `false` when `ptr` is null or
    /// the table is full.
    pub(crate) fn register(&self, ptr: *mut u8) -> bool {
        if ptr.is_null() {
            return false;
        }
        let start_idx = Self::slot_index(ptr);
        for i in 0..CAP {
            let idx = (start_idx + i) & (CAP - 1);
            let slot = &self.slots[idx];
            // Cheap relaxed load avoids CAS invalidations on populated slots.
            if slot.load(Ordering::Relaxed).is_null()
                && slot
                    .compare_exchange(
                        core::ptr::null_mut(),
                        ptr,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
            {
                self.count.fetch_add(1, Ordering::Release);
                return true;
            }
        }
        false
    }

    /// Removes `ptr` from this registry. Returns `false` when `ptr` is null or
    /// not present.
    ///
    /// Scans the entire fixed-size table: the table is small and deallocation
    /// is a cold path, so the full scan is bounded and cheap. Early-exit
    /// heuristics based on a snapshot of `count` are unsound here — a
    /// concurrent [`Self::register`] can publish a non-null slot earlier in
    /// this pointer's probe sequence after the snapshot was taken, exhausting
    /// the budget before the target slot is reached and leaking the allocation
    /// and slot permanently.
    pub(crate) fn unregister(&self, ptr: *mut u8) -> bool {
        if ptr.is_null() {
            return false;
        }
        let start_idx = Self::slot_index(ptr);
        for i in 0..CAP {
            let idx = (start_idx + i) & (CAP - 1);
            let slot = &self.slots[idx];
            if slot.load(Ordering::Acquire) == ptr
                && slot
                    .compare_exchange(
                        ptr,
                        core::ptr::null_mut(),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
            {
                self.count.fetch_sub(1, Ordering::Release);
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_CAP: usize = 1024;

    fn contains(registry: &BoundedPtrRegistry<TEST_CAP>, ptr: *mut u8) -> bool {
        let start_idx = BoundedPtrRegistry::<TEST_CAP>::slot_index(ptr);
        for i in 0..TEST_CAP {
            let idx = (start_idx + i) & (TEST_CAP - 1);
            if registry.slots[idx].load(Ordering::Relaxed) == ptr {
                return true;
            }
        }
        false
    }

    /// One 4 KiB page of probe targets: all contained addresses share the same
    /// registry start index (`addr >> 12` is constant across the page), which
    /// makes probe-sequence collisions deterministic.
    #[repr(align(4096))]
    struct Page([u8; 4096]);

    #[test]
    fn registry_is_bounded_and_reusable() {
        let registry = BoundedPtrRegistry::<TEST_CAP>::new();
        let mut bytes = [0_u8; TEST_CAP + 1];

        for byte in bytes.iter_mut().take(TEST_CAP) {
            assert!(registry.register(core::ptr::from_mut(byte)));
        }

        assert!(!registry.register(core::ptr::from_mut(&mut bytes[TEST_CAP])));
        assert!(registry.unregister(core::ptr::from_mut(&mut bytes[7])));
        assert!(registry.register(core::ptr::from_mut(&mut bytes[TEST_CAP])));
    }

    #[test]
    fn registry_rejects_unknown_pointers() {
        let registry = BoundedPtrRegistry::<TEST_CAP>::new();
        let mut byte = 0_u8;

        assert!(!registry.unregister(core::ptr::from_mut(&mut byte)));
    }

    #[test]
    fn registry_hashing_and_lookup() {
        let registry = BoundedPtrRegistry::<TEST_CAP>::new();
        let mut byte1 = 0_u8;
        let mut byte2 = 0_u8;

        let ptr1 = core::ptr::from_mut(&mut byte1);
        let ptr2 = core::ptr::from_mut(&mut byte2);

        assert!(registry.register(ptr1));
        assert!(contains(&registry, ptr1));
        assert!(!contains(&registry, ptr2));

        assert!(registry.unregister(ptr1));
        assert!(!contains(&registry, ptr1));
    }

    /// Regression test for the removed count-snapshot early exit.
    ///
    /// A register racing with the scan can publish its slot CAS earlier in the
    /// target's probe sequence before its `count` increment is visible to the
    /// scanner; a full scan must still find and reclaim the target slot.
    #[test]
    fn unregister_survives_register_race_and_reclaims_all_slots() {
        let registry = BoundedPtrRegistry::<TEST_CAP>::new();
        let mut page = Page([0; 4096]);
        let base = page.0.as_mut_ptr();
        let start_idx = BoundedPtrRegistry::<TEST_CAP>::slot_index(base);

        let mut ptrs = [core::ptr::null_mut::<u8>(); TEST_CAP];
        for (k, slot_ptr) in ptrs.iter_mut().enumerate() {
            // SAFETY: k < 4096, so the offset stays inside `page`.
            *slot_ptr = unsafe { base.add(k) };
            assert!(registry.register(*slot_ptr));
        }
        assert_eq!(registry.live_allocations(), TEST_CAP);

        for &ptr in ptrs.iter().take(TEST_CAP - 1) {
            assert!(registry.unregister(ptr));
        }
        assert_eq!(registry.live_allocations(), 1);
        let target = ptrs[TEST_CAP - 1];

        // SAFETY: offset 4095 stays inside `page`.
        let racer = unsafe { base.add(4095) };
        registry.slots[start_idx].store(racer, Ordering::Release);

        assert!(registry.unregister(target));
        assert!(!contains(&registry, target));

        registry.count.fetch_add(1, Ordering::Release);
        assert!(registry.unregister(racer));
        assert_eq!(registry.live_allocations(), 0);

        for k in 0..TEST_CAP {
            // SAFETY: k < 4096, so the offset stays inside `page`.
            assert!(registry.register(unsafe { base.add(k) }));
        }
        assert_eq!(registry.live_allocations(), TEST_CAP);
    }

    #[test]
    fn null_pointer_register_and_unregister_are_rejected_without_underflow() {
        let registry = BoundedPtrRegistry::<TEST_CAP>::new();
        assert!(!registry.register(core::ptr::null_mut()));
        assert!(!registry.unregister(core::ptr::null_mut()));
        assert_eq!(registry.live_allocations(), 0);
    }

    #[test]
    fn two_mib_aligned_pointers_spread_across_all_slots() {
        let mut seen = [false; TEST_CAP];
        for i in 0..TEST_CAP {
            let ptr = core::ptr::without_provenance_mut::<u8>(0x1000_0000 + (i << 21));
            seen[BoundedPtrRegistry::<TEST_CAP>::slot_index(ptr)] = true;
        }
        assert!(
            seen.iter().all(|&hit| hit),
            "2 MiB-aligned pointers must hash uniformly across all {TEST_CAP} slots"
        );
        assert_eq!(BoundedPtrRegistry::<TEST_CAP>::new().capacity(), TEST_CAP);
        assert_eq!(BoundedPtrRegistry::<TEST_CAP>::new().live_allocations(), 0);
    }
}
