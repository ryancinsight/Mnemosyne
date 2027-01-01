use core::alloc::{GlobalAlloc, Layout};
use core::marker::PhantomData;

use mnemosyne_local::{
    thread_alloc_layout, thread_alloc_layout_zeroed, thread_free_layout, thread_realloc,
};

use crate::{AllocPolicy, LocalAllocatorSelector, StandardPolicy};
use mnemosyne_local::selector_traits::PolicySlotSelection;

/// The Mnemosyne global allocator structure.
///
/// Implements `core::alloc::GlobalAlloc` and routes allocations to the
/// thread-local cache or global arena.
#[derive(Clone, Copy)]
pub struct Mnemosyne;

/// `Mnemosyne` is `MnemosyneAllocator<StandardPolicy>`: one `GlobalAlloc` body
/// serves both, and the forwarding inlines away.
const STANDARD: MnemosyneAllocator<StandardPolicy> = MnemosyneAllocator::new();

// SAFETY: every method forwards to `MnemosyneAllocator<StandardPolicy>` with
// the same arguments, so this impl inherits that impl's `GlobalAlloc` contract.
unsafe impl GlobalAlloc for Mnemosyne {
    #[inline(always)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::alloc`.
        unsafe { STANDARD.alloc(layout) }
    }

    #[inline(always)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::alloc_zeroed`.
        unsafe { STANDARD.alloc_zeroed(layout) }
    }

    #[inline(always)]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::dealloc`.
        unsafe { STANDARD.dealloc(ptr, layout) }
    }

    #[inline(always)]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::realloc`.
        unsafe { STANDARD.realloc(ptr, layout, new_size) }
    }
}

/// Generic global allocator that is parameterized by an allocation policy `P` and a memory backend `B`.
///
/// This permits zero-cost compile-time configuration of allocator behaviors
/// (e.g. `SecurePolicy` for memory zeroing and poisoning) and backends (e.g. `CudaUnifiedBackend`).
pub struct MnemosyneAllocator<
    P: AllocPolicy,
    B: mnemosyne_arena::HasSegmentPool + LocalAllocatorSelector<B> = mnemosyne_backend::MemoryBackendWrapper,
>(PhantomData<(P, B)>);

impl<
    P: AllocPolicy + PolicySlotSelection<B>,
    B: mnemosyne_arena::HasSegmentPool + LocalAllocatorSelector<B>,
> MnemosyneAllocator<P, B>
{
    /// Creates a new `MnemosyneAllocator` with the specified policy and backend.
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<
    P: AllocPolicy + PolicySlotSelection<B>,
    B: mnemosyne_arena::HasSegmentPool + LocalAllocatorSelector<B>,
> Default for MnemosyneAllocator<P, B>
{
    fn default() -> Self {
        Self::new()
    }
}

unsafe impl<
    P: AllocPolicy + PolicySlotSelection<B>,
    B: mnemosyne_arena::HasSegmentPool + LocalAllocatorSelector<B>,
> GlobalAlloc for MnemosyneAllocator<P, B>
{
    // SAFETY: thread_alloc handles alignment constraints, size validation, and
    // OS mapping, returning null on failure or a valid memory block pointer on success.
    #[inline(always)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // `thread_alloc_layout` rejects `size == 0` through
        // `is_valid_layout_alloc_request`, so an explicit zero guard here
        // would be a redundant branch on the hottest path. The single-source
        // validation returns null for size 0, which is a valid
        // `GlobalAlloc::alloc` result.
        // SAFETY: size and alignment are derived from a valid Layout, and
        // the returned pointer is verified or null.
        unsafe { thread_alloc_layout::<P, B>(layout.size(), layout.align()) }
    }

    #[inline(always)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if P::ZERO_INITIALIZE {
            // Avoid double-zeroing when the policy already guarantees zeroed output.
            // SAFETY: forwarded unchanged; `P::ZERO_INITIALIZE` guarantees zeroes.
            unsafe { self.alloc(layout) }
        } else {
            // SAFETY: size and alignment come from a valid `Layout`; returns
            // null on failure or a zero-initialized block.
            unsafe { thread_alloc_layout_zeroed::<P, B>(layout.size(), layout.align()) }
        }
    }

    // SAFETY: The ptr must be valid and previously returned by alloc.
    // thread_free determines the owner segment/page and returns blocks safely.
    #[inline(always)]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the `GlobalAlloc` contract makes `ptr` a live block of this
        // allocator, allocated with `layout`. std may narrow `ptr` to
        // `layout.size()` bytes (a `Box` retag), short of the whole block
        // `thread_free_layout` asks for; the free-list link, canary and poison
        // writes beyond those bytes are accepted by Tree Borrows and rejected by
        // Stacked Borrows until rust-lang/miri#2686 gives `dealloc`'s argument
        // fresh provenance (ADR 0012, quarantine).
        unsafe { thread_free_layout::<P, B>(ptr, layout.size(), layout.align()) }
    }

    /// In-place `realloc` shortcut for within-class size changes.
    ///
    /// When the new size fits inside the size-class block already reserved
    /// for `ptr`, return `ptr` unchanged — the allocation already covers the
    /// request. This removes the alloc/copy/free round trip of the default
    /// `GlobalAlloc::realloc` and is the common case for `Vec<T>::push`
    /// capacity-rounding, because Mnemosyne rounds small requests up to the
    /// next size class.
    ///
    /// Falls through to the default `alloc + copy + dealloc` path when:
    ///   - `ptr` is null (treated as a fresh allocation),
    ///   - `new_size` is 0 (treated as a deallocation),
    ///   - `new_size` exceeds the current usable size and a new size
    ///     class is required,
    ///   - `new_size` is less than 50% of the current size (capacity-shrink
    ///     heuristic), forcing a real shrink to release memory.
    ///
    /// The policy-aware paths mean a `SecurePolicy` realloc still zeroes and
    /// poisons the slow-path replacement.
    ///
    /// # Safety
    ///
    /// `ptr` must be a previously-returned allocation of this allocator with
    /// the given `layout`; `new_size` must be a valid `Layout` size when
    /// paired with `layout.align()`. Same contract as the default
    /// `GlobalAlloc::realloc`.
    #[inline(always)]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr` and `layout` satisfy the `GlobalAlloc::realloc`
        // contract in this method's `# Safety`, which is identical to
        // `thread_realloc`'s contract.
        unsafe { thread_realloc::<P, B>(ptr, layout, new_size) }
    }
}

/// Forces the Mnemosyne thread-local allocator to initialize for the current
/// thread by performing a minimal allocation and deallocation through the
/// `Mnemosyne` allocator.
///
/// Call this before starting any measurement window (e.g., a
/// [`counting::measure`](crate::counting::measure)) to flush
/// thread-local-state initialization traffic — options parsing, arena segment
/// acquisition, per-thread allocator setup — out of the window so that only
/// the actual code under test is measured.
///
/// # Example
///
/// ```rust,no_run
/// # use mnemosyne::warm_current_thread;
/// warm_current_thread();
/// // ... zero-allocation work; the warm call is outside the measure window
/// ```
pub fn warm_current_thread() {
    let layout = Layout::new::<[u8; 8]>();
    // SAFETY: `layout` is a valid non-zero `Layout` for eight bytes; the
    // returned pointer is null-checked before deallocation.
    let ptr = unsafe { Mnemosyne.alloc(layout) };
    if !ptr.is_null() {
        // SAFETY: `ptr` is a valid allocation from the `Mnemosyne` allocator
        // with `layout`, and is freed exactly once immediately here.
        unsafe { Mnemosyne.dealloc(ptr, layout) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_zeroed_clears_small_and_reused_huge_blocks() {
        for size in [32usize, 1024, 512 * 1024, 2 * 1024 * 1024] {
            let layout = Layout::from_size_align(size, 64).expect("valid layout");
            // SAFETY: valid non-zero layout; pointer checked non-null before use.
            unsafe {
                let dirty = Mnemosyne.alloc(layout);
                assert!(!dirty.is_null());
                dirty.write_bytes(0xA5, size);
                Mnemosyne.dealloc(dirty, layout);

                let zeroed = Mnemosyne.alloc_zeroed(layout);
                assert!(!zeroed.is_null());
                let slice = core::slice::from_raw_parts(zeroed, size);
                assert!(
                    slice.iter().all(|&b| b == 0),
                    "alloc_zeroed({size}) returned non-zero bytes after dirty reuse"
                );
                Mnemosyne.dealloc(zeroed, layout);
            }
        }
    }
}
