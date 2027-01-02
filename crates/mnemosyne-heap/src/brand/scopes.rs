use crate::Heap;
use crate::brand::{SyncRegionToken, ThreadLocalToken};
use crate::raw_heap::RawHeap;
use core::marker::PhantomData;
use melinoe::sync::{sync_region_scope, thread_local_scope};
use mnemosyne_core::AllocPolicy;
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::HasSegmentPool;

/// Executes a closure with a fresh, compile-time unique branded heap and token.
///
/// # Examples
///
/// ```
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper;
/// use mnemosyne_heap::scope;
///
/// scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
///     let val = mnemosyne_heap::BrandedBox::new(&heap, &token, 42)
///         .expect("branded box allocation failed");
///     assert_eq!(*val, 42);
/// });
/// ```
///
/// This example fails to compile because it attempts to escape a branded block from its scope:
///
/// ```compile_fail
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper;
/// use mnemosyne_heap::{scope, BrandedBlock};
///
/// let mut escaped: Option<BrandedBlock<'static, i32>> = None;
/// scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
///     let block = heap.alloc_init(&token, 42)
///         .expect("branded block allocation failed");
///     // This compile error is expected because the 'brand lifetime cannot escape the closure scope:
///     escaped = Some(block);
/// });
/// ```
///
/// Proving that thread-exclusivity bounds are enforced at compile time.
/// Since the melinoe `ThreadLocalToken` is `!Send` and `!Sync`, the following fails to compile:
///
/// ```compile_fail
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper;
/// use mnemosyne_heap::scope;
/// use std::thread;
///
/// scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, token| {
///     // ThreadLocalToken is !Send, so sending it to another thread is a compile error:
///     thread::spawn(move || {
///         let _t = token;
///     });
/// });
/// ```
///
/// Proving that `BrandedBox` is `!Send`:
///
/// ```compile_fail
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper;
/// use mnemosyne_heap::scope;
/// use std::thread;
///
/// scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, token| {
///     let val = heap.alloc_init(&token, 42)
///         .expect("branded box send-bound allocation failed");
///     // SAFETY: `val` was just allocated through `heap` and is exclusively
///     // owned; `BrandedBox::from_raw` takes the allocation back.
///     let boxed = unsafe { mnemosyne_heap::BrandedBox::from_raw(&heap, val) };
///     // BrandedBox is !Send, so sending it to another thread is a compile error:
///     thread::spawn(move || {
///         let _b = boxed;
///     });
/// });
/// ```
///
/// Proving that `BrandedVec` is `!Send`:
///
/// ```compile_fail
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper;
/// use mnemosyne_heap::{scope, BrandedVec};
/// use std::thread;
///
/// scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, token| {
///     let mut vec = BrandedVec::new(&heap);
///     // BrandedVec is !Send, so sending it to another thread is a compile error:
///     thread::spawn(move || {
///         let _v = vec;
///     });
/// });
/// ```
///
/// Proving that two distinct scopes cannot mix allocation tokens or heaps:
///
/// ```compile_fail
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper;
/// use mnemosyne_heap::scope;
///
/// scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap1, mut token1| {
///     scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap2, mut token2| {
///         let val = heap1.alloc_init(&token1, 42)
///             .expect("cross-scope branded allocation failed");
///         // This fails to compile because token2 has a different 'brand:
///         heap2.free(&mut token2, val);
///     });
/// });
/// ```
pub fn scope<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>, F, R>(f: F) -> R
where
    F: for<'brand> FnOnce(Heap<'brand, P, B>, ThreadLocalToken<'brand>) -> R,
{
    // The brand identity, uniqueness, and thread-confined capability token are
    // minted by melinoe. The higher-ranked `'brand` from `thread_local_scope`
    // is shared with the `Heap` constructed under it, so the heap and its token
    // are provably the only pair for this brand and cannot escape the closure.
    thread_local_scope(|token| {
        mnemosyne_local::internal::ensure_options_initialized();
        let heap = Heap {
            raw: RawHeap::new(),
            _phantom: PhantomData,
        };
        f(heap, token)
    })
}

/// Executes a closure with a fresh, thread-portable branded heap and token.
///
/// The heap remains one exclusive allocator owner. A caller may move
/// [`crate::BrandedCell`] handles and [`SyncRegionToken`] into scoped workers,
/// then return them to the owner before reclaiming their blocks through the
/// heap. Payload access is mediated by Melinoe permits and does not allocate or
/// synchronize at runtime.
///
/// # Examples
///
/// ```
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_backend::MemoryBackendWrapper;
/// use mnemosyne_heap::{sync_scope, BrandedCell};
///
/// sync_scope::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, mut token| {
///     let block = heap.alloc_init(&token, 41).expect("allocation failed");
///     // SAFETY: `alloc_init` returned an initialized block owned by `heap`.
///     let cell = unsafe { BrandedCell::from_block(block) };
///     let (cell, mut token) = std::thread::scope(|scope| {
///         scope
///             .spawn(move || {
///                 *cell.borrow_mut(&mut token) += 1;
///                 (cell, token)
///             })
///             .join()
///             .expect("scoped worker panicked")
///     });
///     assert_eq!(*cell.borrow(&token), 42);
///     heap.free(&mut token, unsafe { cell.into_block() });
/// });
/// ```
#[inline]
pub fn sync_scope<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>, F, R>(f: F) -> R
where
    F: for<'brand> FnOnce(Heap<'brand, P, B>, SyncRegionToken<'brand>) -> R,
{
    sync_region_scope(|token| {
        mnemosyne_local::internal::ensure_options_initialized();
        let heap = Heap {
            raw: RawHeap::new(),
            _phantom: PhantomData,
        };
        f(heap, token)
    })
}

struct BulkReclaimGuard<'brand, P, B>(Heap<'brand, P, B>)
where
    P: AllocPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B>;

impl<P, B> Drop for BulkReclaimGuard<'_, P, B>
where
    P: AllocPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
{
    fn drop(&mut self) {
        let _ = self.0.raw.reclaim_bulk();
    }
}

/// Executes a closure with a fresh branded heap whose owned small-class
/// segments are bulk-reclaimed directly to `B::global_segment_pool()` on exit.
///
/// Teardown runs via an RAII guard on both normal return and panic unwind in
/// `O(owned_segments)` time, skipping per-page walks and avoiding segment
/// orphaning even when raw [`crate::BrandedBlock`] allocations inside `f` were
/// not individually freed.
///
/// Because `f` borrows `&Heap<'brand, P, B>` rather than owning it, safe
/// owning handles such as [`crate::BrandedBox`] and [`crate::BrandedVec`]
/// borrowing that heap must run their `Drop` impls before `f` returns and
/// before bulk reclamation executes. Calling `core::mem::forget` on such a
/// handle skips `T::drop` (still memory-safe because no `'brand` reference can
/// escape `f`). Any `unsafe` code that copies a raw pointer out via
/// [`crate::BrandedBlock::as_ptr`] must complete all accesses (and join any
/// threads reading it) before `f` returns.
pub fn scope_bulk<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>, F, R>(f: F) -> R
where
    F: for<'brand> FnOnce(&Heap<'brand, P, B>, ThreadLocalToken<'brand>) -> R,
{
    thread_local_scope(|token| {
        mnemosyne_local::internal::ensure_options_initialized();
        let guard = BulkReclaimGuard(Heap {
            raw: RawHeap::new(),
            _phantom: PhantomData,
        });
        f(&guard.0, token)
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::BrandedBox;
    use core::alloc::Layout;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use mnemosyne_backend::MemoryBackendWrapper;
    use mnemosyne_core::{HardenedPolicy, StandardPolicy};

    struct CountDrop<'a>(&'a AtomicUsize);

    impl Drop for CountDrop<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn alloc_unfreed_blocks_and_verify_no_orphans<P: AllocPolicy>() {
        let orphan_pool = <MemoryBackendWrapper as HasSegmentPool>::global_orphan_pool();
        let initial_orphans = orphan_pool.retained_count();
        let drops = AtomicUsize::new(0);
        let layout = Layout::from_size_align(64, 8).expect("valid layout");

        scope_bulk::<P, MemoryBackendWrapper, _, _>(|heap, token| {
            let boxed =
                BrandedBox::new(heap, &token, CountDrop(&drops)).expect("boxed alloc failed");
            for _ in 0..128 {
                let block = heap.alloc(&token, layout).expect("raw block alloc failed");
                // Intentionally leave raw `BrandedBlock` unfreed for bulk reclamation.
                let _ = block;
            }
            assert_eq!(drops.load(Ordering::SeqCst), 0);
            let _ = boxed;
        });

        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(orphan_pool.retained_count(), initial_orphans);
    }

    #[test]
    fn scope_bulk_reclaims_unfreed_blocks_without_orphaning_standard_and_hardened() {
        alloc_unfreed_blocks_and_verify_no_orphans::<StandardPolicy>();
        alloc_unfreed_blocks_and_verify_no_orphans::<HardenedPolicy>();
    }

    #[test]
    fn scope_bulk_runs_box_drop_and_reclaims_on_unwind() {
        let orphan_pool = <MemoryBackendWrapper as HasSegmentPool>::global_orphan_pool();
        let initial_orphans = orphan_pool.retained_count();
        let drops = AtomicUsize::new(0);
        let layout = Layout::from_size_align(64, 8).expect("valid layout");

        let previous_hook = std::panic::take_hook();
        std::panic::set_hook(std::boxed::Box::new(|_| {}));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scope_bulk::<StandardPolicy, MemoryBackendWrapper, _, _>(|heap, token| {
                let _boxed =
                    BrandedBox::new(heap, &token, CountDrop(&drops)).expect("boxed alloc failed");
                for _ in 0..32 {
                    let _ = heap.alloc(&token, layout).expect("raw block alloc failed");
                }
                std::panic!("deliberate unwind inside scope_bulk");
            });
        }));
        std::panic::set_hook(previous_hook);

        assert!(result.is_err());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(orphan_pool.retained_count(), initial_orphans);
    }
}
