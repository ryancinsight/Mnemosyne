//! Multiplexed M:N worker shard pool over `RawHeap`.
//!
//! Maps `M` caller threads onto `N` cache-line-isolated `RawHeap` shards
//! (default `N = 8`) with zero channel overhead on `alloc`/`free`. Cold-path
//! maintenance is signaled out-of-band through each shard's
//! [`mnemosyne_core::sync::ShardWakeMask`] and executed only when a lease
//! holder explicitly calls [`ShardLease::sweep_if_signaled`].
//!
//! [`ShardPoolStats`] reports raw counters only (no derived statistics,
//! preserving the `tyche` boundary from Atlas ADR 0026).

use crate::raw_heap::RawHeap;
use core::alloc::Layout;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use mnemosyne_core::AllocPolicy;
use mnemosyne_core::sync::{ShardWakeMask, WakeEvent};
use mnemosyne_local::LocalAllocatorSelector;
use mnemosyne_local::internal::HasSegmentPool;

/// Raw counter snapshot for a [`WorkerShardPool`].
///
/// All fields are relaxed point-in-time reads (raw counters only per Atlas
/// ADR 0026; higher-order statistical summaries belong in `tyche`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct ShardPoolStats {
    /// Total number of shards managed by the pool (`N`).
    pub shard_count: usize,
    /// Shards currently leased out when the snapshot was sampled.
    pub busy_shards: usize,
    /// Cumulative successful shard leases acquired.
    pub total_acquires: u64,
    /// Cumulative shard leases released.
    pub total_releases: u64,
    /// Cumulative acquires that missed their first probe and scanned/spun.
    pub total_contended_acquires: u64,
    /// Cumulative cold-path maintenance sweeps executed via
    /// [`ShardLease::sweep_if_signaled`].
    pub sweep_count: u64,
}

#[repr(align(64))]
struct CacheAlignedShard<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> {
    busy: AtomicBool,
    wake: ShardWakeMask,
    heap: core::cell::UnsafeCell<RawHeap<P, B>>,
    acquires: AtomicU64,
    releases: AtomicU64,
    contended: AtomicU64,
    sweeps: AtomicU64,
}

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> CacheAlignedShard<P, B> {
    const fn new() -> Self {
        Self {
            busy: AtomicBool::new(false),
            wake: ShardWakeMask::new(),
            heap: core::cell::UnsafeCell::new(RawHeap::new()),
            acquires: AtomicU64::new(0),
            releases: AtomicU64::new(0),
            contended: AtomicU64::new(0),
            sweeps: AtomicU64::new(0),
        }
    }
}

/// Fixed-size M:N shard pool multiplexing arbitrary worker threads over `N`
/// statically monomorphized `RawHeap` instances (`zero dyn`, `no_std`).
pub struct WorkerShardPool<
    P: AllocPolicy,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
    const N: usize = 8,
> {
    shards: [CacheAlignedShard<P, B>; N],
    cursor: AtomicUsize,
}

// SAFETY: each shard's `RawHeap` is exclusively leased through its `busy`
// `AtomicBool` (`Acquire` on lease acquisition, `Release` on drop).
unsafe impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>, const N: usize> Send
    for WorkerShardPool<P, B, N>
{
}
// SAFETY: concurrent callers acquire disjoint shards via `busy` CAS; `wake`
// and all counters are atomic.
unsafe impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>, const N: usize> Sync
    for WorkerShardPool<P, B, N>
{
}

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>, const N: usize> Default
    for WorkerShardPool<P, B, N>
{
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>, const N: usize>
    WorkerShardPool<P, B, N>
{
    /// Creates a new pool with `N` idle shards.
    ///
    /// Fails to compile if `N == 0`.
    #[must_use]
    pub const fn new() -> Self {
        const {
            assert!(N >= 1, "WorkerShardPool requires at least one shard");
        }
        Self {
            shards: [const { CacheAlignedShard::new() }; N],
            cursor: AtomicUsize::new(0),
        }
    }

    /// Number of shards (`N`) managed by this pool.
    #[inline(always)]
    #[must_use]
    pub const fn shard_count(&self) -> usize {
        N
    }

    /// Attempts a single non-blocking pass over all `N` shards to lease an idle
    /// shard.
    #[inline]
    #[must_use]
    pub fn try_acquire(&self) -> Option<ShardLease<'_, P, B>> {
        let start = self.cursor.fetch_add(1, Ordering::Relaxed) % N;
        self.try_acquire_from(start)
    }

    /// Acquires an exclusive shard lease, rotating across shards and spinning
    /// with [`core::hint::spin_loop`] until a shard becomes available.
    ///
    /// Callers in `std` environments that want yielding or bounded backoff
    /// should poll [`Self::try_acquire`] instead.
    #[inline]
    #[must_use]
    pub fn acquire(&self) -> ShardLease<'_, P, B> {
        let start = self.cursor.fetch_add(1, Ordering::Relaxed) % N;
        self.acquire_from(start)
    }

    /// Acquires a shard lease preferring `hint % N` before scanning peers.
    #[inline]
    #[must_use]
    pub fn acquire_preferred(&self, hint: usize) -> ShardLease<'_, P, B> {
        self.acquire_from(hint % N)
    }

    /// Sets an out-of-band [`WakeEvent`] bit on shard `shard_index % N` so its
    /// next [`ShardLease::sweep_if_signaled`] runs maintenance.
    #[inline]
    pub fn signal_maintenance(&self, shard_index: usize, event: WakeEvent) -> bool {
        self.shards[shard_index % N].wake.signal_event(event)
    }

    /// Signals an out-of-band [`WakeEvent`] bit across every shard in the pool.
    pub fn signal_all(&self, event: WakeEvent) {
        for shard in &self.shards {
            let _ = shard.wake.signal_event(event);
        }
    }

    /// Returns a relaxed snapshot of raw pool counters.
    #[must_use]
    pub fn stats(&self) -> ShardPoolStats {
        let mut busy_shards = 0usize;
        let mut total_acquires = 0u64;
        let mut total_releases = 0u64;
        let mut total_contended_acquires = 0u64;
        let mut sweep_count = 0u64;
        for shard in &self.shards {
            if shard.busy.load(Ordering::Relaxed) {
                busy_shards += 1;
            }
            total_acquires = total_acquires.saturating_add(shard.acquires.load(Ordering::Relaxed));
            total_releases = total_releases.saturating_add(shard.releases.load(Ordering::Relaxed));
            total_contended_acquires =
                total_contended_acquires.saturating_add(shard.contended.load(Ordering::Relaxed));
            sweep_count = sweep_count.saturating_add(shard.sweeps.load(Ordering::Relaxed));
        }
        ShardPoolStats {
            shard_count: N,
            busy_shards,
            total_acquires,
            total_releases,
            total_contended_acquires,
            sweep_count,
        }
    }

    #[inline]
    fn try_acquire_from(&self, start: usize) -> Option<ShardLease<'_, P, B>> {
        for offset in 0..N {
            let idx = (start + offset) % N;
            let shard = &self.shards[idx];
            if shard
                .busy
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                shard.acquires.fetch_add(1, Ordering::Relaxed);
                if offset > 0 {
                    shard.contended.fetch_add(1, Ordering::Relaxed);
                }
                return Some(ShardLease {
                    shard,
                    shard_index: idx,
                    _not_send_sync: PhantomData,
                });
            }
        }
        None
    }

    #[inline]
    fn acquire_from(&self, start: usize) -> ShardLease<'_, P, B> {
        let mut first_round = true;
        loop {
            for offset in 0..N {
                let idx = (start + offset) % N;
                let shard = &self.shards[idx];
                if !shard.busy.load(Ordering::Relaxed)
                    && shard
                        .busy
                        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                        .is_ok()
                {
                    shard.acquires.fetch_add(1, Ordering::Relaxed);
                    if !first_round || offset > 0 {
                        shard.contended.fetch_add(1, Ordering::Relaxed);
                    }
                    return ShardLease {
                        shard,
                        shard_index: idx,
                        _not_send_sync: PhantomData,
                    };
                }
            }
            first_round = false;
            core::hint::spin_loop();
        }
    }
}

/// Exclusive thread-confined lease over one shard in a [`WorkerShardPool`].
///
/// Intentionally `!Send + !Sync` so a single lease cannot be transferred or
/// shared across threads while its shard is marked busy.
///
/// ```compile_fail
/// use mnemosyne_backend::MemoryBackendWrapper as Backend;
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_heap::ShardLease;
///
/// fn assert_send<T: Send>() {}
/// assert_send::<ShardLease<'_, StandardPolicy, Backend>>();
/// ```
pub struct ShardLease<'a, P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> {
    shard: &'a CacheAlignedShard<P, B>,
    shard_index: usize,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> ShardLease<'_, P, B> {
    /// Index of the leased shard within its owning pool (`0..N`).
    #[inline(always)]
    #[must_use]
    pub fn shard_index(&self) -> usize {
        self.shard_index
    }

    /// Allocates a block matching `layout` directly from this shard with zero
    /// channel overhead.
    #[inline(always)]
    #[must_use]
    pub fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `self` exclusively holds `shard.busy` and is `!Send + !Sync`.
        unsafe { (*self.shard.heap.get()).alloc(layout) }
    }

    /// Frees a block previously allocated from this **same** shard.
    ///
    /// # Safety
    ///
    /// `ptr` must be null or a live allocation produced by this shard
    /// (`shard_index`) and not yet freed.
    #[inline(always)]
    pub unsafe fn free(&self, ptr: *mut u8) {
        // SAFETY: `self` exclusively holds `shard.busy` and caller guarantees
        // `ptr` originated from this shard.
        unsafe { (*self.shard.heap.get()).free_owned_unchecked(ptr) };
    }

    /// Reallocates a block previously allocated from this **same** shard.
    ///
    /// # Safety
    ///
    /// Same contract as `RawHeap::realloc_owned_unchecked`: `ptr` must be null
    /// or live from this shard under `layout`, and `usable_size` must match
    /// its capacity.
    #[inline(always)]
    #[must_use]
    pub unsafe fn realloc(
        &self,
        ptr: *mut u8,
        layout: Layout,
        new_layout: Layout,
        usable_size: usize,
    ) -> *mut u8 {
        // SAFETY: `self` exclusively holds `shard.busy`.
        unsafe {
            (*self.shard.heap.get()).realloc_owned_unchecked(ptr, layout, new_layout, usable_size)
        }
    }

    /// Drains maintenance wake bits on this shard and runs a single cold-path
    /// defragmentation sweep if any maintenance event was signaled.
    ///
    /// Returns `true` if a sweep ran.
    pub fn sweep_if_signaled(&self) -> bool {
        const SWEEP_MASK: u64 = WakeEvent::DecayDue.bit()
            | WakeEvent::DomainPressureHigh.bit()
            | WakeEvent::ExternalFlushRequested.bit();
        let batch = self.shard.wake.take_events_matching(SWEEP_MASK);
        if batch.is_empty() {
            return false;
        }
        // SAFETY: `self` exclusively holds `shard.busy` and is `!Send + !Sync`.
        let heap = unsafe { &*self.shard.heap.get() };
        if !heap.sweep() {
            return false;
        }
        self.shard.sweeps.fetch_add(1, Ordering::Relaxed);
        true
    }
}

impl<P: AllocPolicy, B: HasSegmentPool + LocalAllocatorSelector<B>> Drop for ShardLease<'_, P, B> {
    #[inline(always)]
    fn drop(&mut self) {
        self.shard.releases.fetch_add(1, Ordering::Relaxed);
        // Release publishes every mutation performed on `shard.heap` to the
        // next Acquire lease holder.
        self.shard.busy.store(false, Ordering::Release);
    }
}
