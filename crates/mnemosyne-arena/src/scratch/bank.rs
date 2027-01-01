//! Scratch bank implementation for keeping multiple related pools together.

use super::element::ScratchElement;
use super::pool::{MAX_POOL_SLOTS, Pool};
use mnemosyne_core::region::policy::Policy;

/// A fixed set of same-typed scratch pools for domain-specific temporary roles.
///
/// Transform crates commonly need several independent thread-local scratch
/// buffers for one element type: e.g. Stockham data, PFA data, Rader padding,
/// and Bluestein chirps. `ScratchBank<T, N>` keeps those roles in one
/// const-generic provider-owned container while preserving the same zero-copy
/// [`crate::scratch::ScratchPool::with_scratch`] access contract for each slot.
pub struct Bank<T: ScratchElement, const N: usize, P: Policy> {
    pools: [Pool<T, P>; N],
}

// SAFETY: a `ScratchBank` owns its `N` `ScratchPool`s by value with no shared
// aliasing, and each `ScratchPool<T>` is itself `Send` (its buffers uniquely own
// their storage). Transferring the whole bank to another thread is therefore
// sound. Like `ScratchPool` it is deliberately not `Sync` (single-thread,
// `thread_local!`-owned access only).

impl<P: Policy, T: ScratchElement, const N: usize> Default for Bank<T, N, P> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Policy, T: ScratchElement, const N: usize> Bank<T, N, P> {
    /// Creates a bank of empty scratch pools.
    #[inline]
    pub const fn new() -> Self {
        Self {
            pools: [const { Pool::new() }; N],
        }
    }

    /// Runs `f` with scratch from slot `INDEX`, sized to exactly `n` elements.
    ///
    /// `INDEX` is a const generic so role selection is resolved at compile
    /// time at monomorphized call sites.
    ///
    /// # Panics
    ///
    /// Panics when `INDEX >= N`.
    #[inline]
    pub fn with_scratch<const INDEX: usize, R>(
        &self,
        n: usize,
        f: impl FnOnce(&mut [T]) -> R,
    ) -> R {
        assert!(INDEX < N, "Bank slot index out of range");
        self.pools[INDEX].with_scratch(n, f)
    }

    /// Like [`with_scratch`](Self::with_scratch), but records the request so a
    /// later [`release`](Self::release) can reclaim above the working set.
    /// See [`crate::scratch::ScratchPool::with_scratch_bounded`] for the full contract.
    ///
    /// # Panics
    ///
    /// Panics when `INDEX >= N`.
    #[inline]
    pub fn with_scratch_bounded<const INDEX: usize, R>(
        &self,
        n: usize,
        f: impl FnOnce(&mut [T]) -> R,
    ) -> R {
        assert!(INDEX < N, "Bank slot index out of range");
        self.pools[INDEX].with_scratch_bounded(n, f)
    }

    /// Reclaims every pool's storage above its recorded provision.
    /// See [`crate::scratch::ScratchPool::release`] for the contract and the quiescent-calling
    /// rhythm this is designed for.
    ///
    /// Returns the per-pool, per-slot capacities after reclamation.
    pub fn release(&self) -> [[usize; MAX_POOL_SLOTS]; N] {
        let mut capacities = [[0usize; MAX_POOL_SLOTS]; N];
        for (pool, out) in self.pools.iter().zip(capacities.iter_mut()) {
            *out = pool.release();
        }
        capacities
    }

    /// Clears every pool's recorded provisions so a later
    /// [`release`](Self::release) reclaims every slot entirely.
    /// See [`crate::scratch::ScratchPool::reset`].
    pub fn reset(&self) {
        for pool in &self.pools {
            pool.reset();
        }
    }

    /// Returns the primary capacity for slot `INDEX`.
    ///
    /// Forwards to [`crate::scratch::ScratchPool::capacity`] and inherits its contract: the
    /// figure is readable at any time, including from inside a live
    /// [`Self::with_scratch`] borrow of the same slot.
    ///
    /// # Panics
    ///
    /// Panics when `INDEX >= N`.
    #[inline]
    pub fn capacity<const INDEX: usize>(&self) -> usize {
        assert!(INDEX < N, "Bank slot index out of range");
        self.pools[INDEX].capacity()
    }

    /// Returns the capacity of slot `slot` in pool `INDEX`.
    ///
    /// This is the bank-level equivalent of [`crate::scratch::ScratchPool::slot_capacity`]. It
    /// keeps the per-slot mirror visible without requiring a live borrow to the
    /// slot itself, which makes hot-loop capacity accounting and warmup tuning
    /// easier to reason about while preserving the same zero-copy semantics.
    ///
    /// # Panics
    ///
    /// Panics when `INDEX >= N` or `slot >= MAX_POOL_SLOTS`.
    #[inline]
    pub fn slot_capacity<const INDEX: usize>(&self, slot: usize) -> usize {
        assert!(INDEX < N, "Bank pool index out of range");
        assert!(slot < MAX_POOL_SLOTS, "Bank slot index out of range");
        self.pools[INDEX].slot_capacity(slot)
    }

    /// Returns the current borrow depth for slot `INDEX`.
    ///
    /// # Panics
    ///
    /// Panics when `INDEX >= N`.
    #[inline]
    pub fn borrow_depth<const INDEX: usize>(&self) -> u8 {
        assert!(INDEX < N, "Bank slot index out of range");
        self.pools[INDEX].borrow_depth()
    }

    /// Provides uninitialized scratch from slot `INDEX` to `f`.
    ///
    /// Like [`with_scratch`][Self::with_scratch] but skips the zero-
    /// initialization of newly grown capacity. The caller must write every
    /// element of the returned slice before reading it.
    ///
    /// # Safety
    ///
    /// The callback inherits the initialization and pointer lifetime
    /// requirements of [`crate::scratch::ScratchPool::with_scratch_uninit`].
    ///
    /// # Panics
    ///
    /// Panics when `INDEX >= N`.
    #[inline]
    pub unsafe fn with_scratch_uninit<const INDEX: usize, R>(
        &self,
        n: usize,
        f: impl FnOnce(*mut [T]) -> R,
    ) -> R {
        assert!(INDEX < N, "Bank slot index out of range");
        // SAFETY: forwarded — caller satisfies the initialization contract.
        unsafe { self.pools[INDEX].with_scratch_uninit(n, f) }
    }

    /// Prewarms slot `INDEX` to at least `min_capacity` elements.
    ///
    /// Forwards to [`crate::scratch::ScratchPool::prewarm`]. No-op when borrowed.
    ///
    /// # Panics
    ///
    /// Panics when `INDEX >= N`.
    #[inline]
    pub fn prewarm<const INDEX: usize>(&self, min_capacity: usize) {
        assert!(INDEX < N, "Bank slot index out of range");
        self.pools[INDEX].prewarm(min_capacity);
    }

    /// Batch-prewarms every pool in the bank using the per-pool slot layout.
    ///
    /// `sizes[i]` is interpreted as the minimum capacity for the `i`th slot of
    /// every pool inside this bank. The method mirrors
    /// [`crate::scratch::ScratchPool::preload`]: out-of-range entries are ignored and zero-sized
    /// entries are skipped. This lets a caller warm the entire bank in one call
    /// while keeping the same single-threaded, zero-copy semantics.
    #[inline]
    pub fn preload(&self, sizes: &[usize]) {
        for pool in &self.pools {
            pool.preload(sizes);
        }
    }

    /// Returns the total backing bytes for slot `INDEX` across all of its slots.
    ///
    /// # Panics
    ///
    /// Panics when `INDEX >= N`.
    #[inline]
    pub fn total_capacity_bytes<const INDEX: usize>(&self) -> usize {
        assert!(INDEX < N, "Bank slot index out of range");
        self.pools[INDEX].total_capacity_bytes()
    }

    /// Releases every slot in every pool without tearing down the bank itself.
    ///
    /// This is the bank-level companion to [`crate::scratch::ScratchPool::shrink_all_slots`].
    /// It is useful for workload boundaries where the allocator should drop all
    /// warm scratch allocations before switching to a new transform pipeline.
    #[inline]
    pub fn shrink_all_slots(&self) {
        for pool in &self.pools {
            pool.shrink_all_slots();
        }
    }
}

/// ScratchBank with the selected allocation policy.
pub type ScratchBank<T, const N: usize> = Bank<T, N, mnemosyne_core::region::policy::Process>;
