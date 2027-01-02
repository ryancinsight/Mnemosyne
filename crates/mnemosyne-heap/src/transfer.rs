//! Fence-gated cross-thread transfer leases and bounded retirement quarantine.
//!
//! This module supports zero-copy handoff of heap-owned payloads across
//! threads and execution domains (issue `#517`, ADR 0015, Moirai ADR 0071
//! bind-reply-before-dispatch). A [`TransferLease`] binds a single typed
//! allocation to a [`mnemosyne_core::MemoryDomainId`], a shared [`FenceState`], and a target
//! [`FenceEpoch`], releasing the backing block only after the fence completes.

use core::alloc::Layout;
use core::marker::PhantomData;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, Ordering};
use mnemosyne_core::{
    Align, AllocPolicy, MemoryDomainId, RequestedBytes, ShardWakeMask, WakeBatch, WakeEvent,
};
use mnemosyne_local::internal::HasSegmentPool;
use mnemosyne_local::{LocalAllocatorSelector, PolicySlotSelection};

/// Monotonically advancing synchronization fence epoch.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FenceEpoch(u64);

impl FenceEpoch {
    /// Initial epoch value before any fence signal has completed.
    pub const ZERO: Self = Self(0);

    /// Wraps a raw 64-bit fence epoch value.
    #[must_use]
    #[inline]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw 64-bit fence epoch value.
    #[must_use]
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Returns the next epoch, or `None` on `u64` overflow.
    #[must_use]
    #[inline]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

/// Cache-line-isolated atomic completion frontier for a transfer fence.
///
/// Producers advance the completed epoch with `Release` ordering via
/// [`Self::advance`] or [`Self::signal_complete`]; consumers observe completion
/// with `Acquire` ordering via [`Self::completed_epoch`] or
/// [`Self::is_complete`].
#[repr(C, align(64))]
pub struct FenceState {
    completed: AtomicU64,
}

const _: () = assert!(
    core::mem::size_of::<FenceState>() == 64,
    "FenceState must occupy exactly one 64-byte cache line"
);
const _: () = assert!(
    core::mem::align_of::<FenceState>() == 64,
    "FenceState must be 64-byte aligned to avoid false sharing"
);

impl FenceState {
    /// Creates a new fence state initialized to [`FenceEpoch::ZERO`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            completed: AtomicU64::new(0),
        }
    }

    /// Loads the highest completed [`FenceEpoch`] with `Acquire` ordering.
    #[must_use]
    #[inline]
    pub fn completed_epoch(&self) -> FenceEpoch {
        FenceEpoch::new(self.completed.load(Ordering::Acquire))
    }

    /// Returns `true` when the completed epoch has reached or passed `target`.
    #[must_use]
    #[inline]
    pub fn is_complete(&self, target: FenceEpoch) -> bool {
        self.completed_epoch() >= target
    }

    /// Monotonically advances the completed epoch to at least `epoch` with
    /// `Release` ordering and returns `max(previous, epoch)`.
    #[inline]
    pub fn advance(&self, epoch: FenceEpoch) -> FenceEpoch {
        let prev = self.completed.fetch_max(epoch.get(), Ordering::Release);
        FenceEpoch::new(prev.max(epoch.get()))
    }

    /// Monotonically advances the completed epoch to at least `epoch` with
    /// `Release` ordering and, if `epoch` strictly exceeded the prior value,
    /// signals [`WakeEvent::DeviceFenceReady`] on `wake` when provided.
    ///
    /// Returns `max(previous, epoch)`.
    #[inline]
    pub fn signal_complete(&self, epoch: FenceEpoch, wake: Option<&ShardWakeMask>) -> FenceEpoch {
        let prev = self.completed.fetch_max(epoch.get(), Ordering::Release);
        if epoch.get() > prev
            && let Some(mask) = wake
        {
            let _ = mask.signal_event(WakeEvent::DeviceFenceReady);
        }
        FenceEpoch::new(prev.max(epoch.get()))
    }
}

impl Default for FenceState {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// Drops the `T` stored at `ptr` and then returns the full backing allocation
/// to `mnemosyne_local::thread_free::<P, B>`, even if `T::drop` unwinds.
///
/// # Safety
///
/// `ptr` must be a non-null pointer returned by
/// `mnemosyne_local::thread_alloc::<P, B>(size_of::<T>(), align_of::<T>())`
/// with full-block provenance, pointing to a live, aligned, initialized `T`,
/// and must be released exactly once.
unsafe fn release_typed<T, P, B>(ptr: NonNull<u8>)
where
    P: AllocPolicy + PolicySlotSelection<B>,
    B: HasSegmentPool + LocalAllocatorSelector<B>,
{
    struct FreeOnDrop<P, B>
    where
        P: AllocPolicy + PolicySlotSelection<B>,
        B: HasSegmentPool + LocalAllocatorSelector<B>,
    {
        ptr: NonNull<u8>,
        _marker: PhantomData<(P, B)>,
    }

    impl<P, B> Drop for FreeOnDrop<P, B>
    where
        P: AllocPolicy + PolicySlotSelection<B>,
        B: HasSegmentPool + LocalAllocatorSelector<B>,
    {
        fn drop(&mut self) {
            // SAFETY: `release_typed`'s contract guarantees `self.ptr` came
            // from `thread_alloc::<P, B>` with full-block provenance and is
            // freed exactly once, on both normal return and unwind.
            unsafe {
                mnemosyne_local::thread_free::<P, B>(self.ptr.as_ptr());
            }
        }
    }

    let _guard = FreeOnDrop::<P, B> {
        ptr,
        _marker: PhantomData,
    };
    // SAFETY: `release_typed`'s contract guarantees `ptr` points to a live,
    // aligned, initialized `T` dropped once here; `_guard` frees the backing
    // block afterwards even if `T::drop` panics.
    unsafe {
        core::ptr::drop_in_place(ptr.cast::<T>().as_ptr());
    }
}

/// Exclusively owned, zero-copy transfer allocation gated by a [`FenceState`].
///
/// The destructor function pointer is monomorphized per `(T, P, B)` with no
/// trait-object dispatch. Dropping a lease whose fence has not yet reached [`Self::retire_epoch`]
/// intentionally skips both `T::drop` and deallocation to prevent premature
/// reuse of an in-flight buffer (which also triggers leak checks such as
/// Miri); callers should either release explicitly via [`Self::try_release`] or
/// enqueue the lease into [`FenceQuarantine::retire`].
#[must_use = "dropping a pending TransferLease skips both T::drop and deallocation; call try_release or FenceQuarantine::retire"]
pub struct TransferLease<'fence, T> {
    ptr: NonNull<T>,
    domain: MemoryDomainId,
    fence: &'fence FenceState,
    retire_epoch: FenceEpoch,
    release_fn: unsafe fn(NonNull<u8>),
    released: bool,
}

// SAFETY: `TransferLease` holds exclusive ownership of the allocation at `ptr`
// (no aliasing handles exist), `release_fn` targets Mnemosyne's cross-thread
// `thread_free` path with no captured state, `fence` is a shared reference to
// `FenceState` (which is `Sync` via `AtomicU64`), and `T: Send` permits moving
// the owned payload across threads.
unsafe impl<T: Send> Send for TransferLease<'_, T> {}

impl<'fence, T> TransferLease<'fence, T> {
    /// Allocates and initializes `value` through `mnemosyne_local::thread_alloc`
    /// and binds its retirement to `(fence, retire_epoch)` in `domain`.
    ///
    /// Returns `None` for zero-sized `T` or when allocation fails.
    #[must_use]
    pub fn try_alloc<P, B>(
        value: T,
        domain: MemoryDomainId,
        fence: &'fence FenceState,
        retire_epoch: FenceEpoch,
    ) -> Option<Self>
    where
        P: AllocPolicy + PolicySlotSelection<B>,
        B: HasSegmentPool + LocalAllocatorSelector<B>,
    {
        let layout = Layout::new::<T>();
        if layout.size() == 0 {
            return None;
        }
        // SAFETY: `layout.size()` is non-zero and `layout.align()` is a valid
        // power of two produced by `Layout::new::<T>()`.
        let raw = unsafe { mnemosyne_local::thread_alloc::<P, B>(layout.size(), layout.align()) };
        let ptr = NonNull::new(raw)?.cast::<T>();
        // SAFETY: `thread_alloc` returned a non-null, uniquely owned,
        // uninitialized allocation sized and aligned for `T`; `write` moves
        // `value` into place without reading uninitialized storage.
        unsafe {
            ptr.as_ptr().write(value);
        }
        Some(Self {
            ptr,
            domain,
            fence,
            retire_epoch,
            release_fn: release_typed::<T, P, B>,
            released: false,
        })
    }

    /// Returns a shared reference to the leased payload.
    #[must_use]
    #[inline]
    pub fn get(&self) -> &T {
        // SAFETY: `self.ptr` points to a live, initialized `T` exclusively
        // owned by this lease while `self` is borrowed (it cannot be released
        // until `try_release`, `retire`, or `Drop` consumes/mutates `self`).
        unsafe { self.ptr.as_ref() }
    }

    /// Returns an exclusive reference to the leased payload.
    #[must_use]
    #[inline]
    pub fn get_mut(&mut self) -> &mut T {
        // SAFETY: `self.ptr` points to a live, initialized `T` exclusively
        // owned by this lease, and `&mut self` forbids aliasing borrows.
        unsafe { self.ptr.as_mut() }
    }

    /// Returns the raw constant pointer to the leased payload.
    #[must_use]
    #[inline]
    pub const fn as_ptr(&self) -> *const T {
        self.ptr.as_ptr()
    }

    /// Returns the [`MemoryDomainId`] associated with this lease.
    #[must_use]
    #[inline]
    pub const fn domain(&self) -> MemoryDomainId {
        self.domain
    }

    /// Returns the [`FenceEpoch`] required before freeing this lease.
    #[must_use]
    #[inline]
    pub const fn retire_epoch(&self) -> FenceEpoch {
        self.retire_epoch
    }

    /// Returns `true` when the bound [`FenceState`] has reached or passed
    /// [`Self::retire_epoch`].
    #[must_use]
    #[inline]
    pub fn is_fence_complete(&self) -> bool {
        self.fence.is_complete(self.retire_epoch)
    }

    /// Returns the payload size requested for `T`.
    #[must_use]
    #[inline]
    pub const fn requested_bytes(&self) -> RequestedBytes {
        RequestedBytes::new(Layout::new::<T>().size())
    }

    /// Returns the alignment required for `T`.
    #[must_use]
    #[inline]
    pub const fn alignment(&self) -> Align {
        // SAFETY: `Layout::new::<T>().align()` is always a non-zero power of two.
        unsafe { Align::new_unchecked(Layout::new::<T>().align()) }
    }

    /// Releases the lease immediately if its fence has completed.
    ///
    /// # Errors
    ///
    /// Returns `Err(self)` without dropping or freeing the payload if the bound
    /// fence has not yet reached [`Self::retire_epoch`].
    #[inline]
    pub fn try_release(mut self) -> Result<(), Self> {
        if self.is_fence_complete() {
            self.released = true;
            // SAFETY: `self.released` was `false`, so `self.ptr` is live and
            // uniquely owned; marking `released = true` first prevents `Drop`
            // from freeing again even if `T::drop` panics. The fence has
            // reached `self.retire_epoch`.
            unsafe { (self.release_fn)(self.ptr.cast()) };
            Ok(())
        } else {
            Err(self)
        }
    }
}

impl<T> AsRef<T> for TransferLease<'_, T> {
    #[inline]
    fn as_ref(&self) -> &T {
        self.get()
    }
}

impl<T> AsMut<T> for TransferLease<'_, T> {
    #[inline]
    fn as_mut(&mut self) -> &mut T {
        self.get_mut()
    }
}

impl<T> core::fmt::Debug for TransferLease<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TransferLease")
            .field("ptr", &self.ptr.as_ptr())
            .field("domain", &self.domain)
            .field("retire_epoch", &self.retire_epoch)
            .field("released", &self.released)
            .finish()
    }
}

impl<T> Drop for TransferLease<'_, T> {
    fn drop(&mut self) {
        if !self.released && self.is_fence_complete() {
            self.released = true;
            // SAFETY: `self.released` was `false`, so `self.ptr` is live and
            // uniquely owned, and the bound fence has reached
            // `self.retire_epoch`.
            unsafe { (self.release_fn)(self.ptr.cast()) };
        }
    }
}

#[derive(Clone, Copy)]
struct RetiredEntry {
    ptr: NonNull<u8>,
    retire_epoch: FenceEpoch,
    release_fn: unsafe fn(NonNull<u8>),
}

/// Fixed-capacity retirement ring holding pending [`TransferLease`] allocations
/// until their shared [`FenceState`] completes.
///
/// Entries are stored inline with zero heap allocation and zero dynamic
/// dispatch. Dropping the quarantine drains every entry whose fence epoch has
/// completed; still-pending entries are left untouched to preserve DMA safety.
pub struct FenceQuarantine<'fence, const CAP: usize> {
    entries: [Option<RetiredEntry>; CAP],
    len: usize,
    fence: &'fence FenceState,
}

impl<'fence, const CAP: usize> FenceQuarantine<'fence, CAP> {
    /// Creates an empty quarantine bound to `fence`.
    #[must_use]
    pub const fn new(fence: &'fence FenceState) -> Self {
        Self {
            entries: [None; CAP],
            len: 0,
            fence,
        }
    }

    /// Returns the number of currently quarantined pending leases.
    #[must_use]
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` when no leases are currently quarantined.
    #[must_use]
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the maximum number of pending leases this quarantine can hold.
    #[must_use]
    #[inline]
    pub const fn capacity(&self) -> usize {
        CAP
    }

    /// Retires `lease` against this quarantine's [`FenceState`].
    ///
    /// Returns `Ok(true)` if the lease's fence had already completed and it was
    /// released immediately, or `Ok(false)` if it was parked in the quarantine
    /// pending fence completion.
    ///
    /// # Errors
    ///
    /// Returns `Err(lease)` intact if `lease` is bound to a different
    /// [`FenceState`] instance or if all `CAP` quarantine slots are occupied.
    pub fn retire<T>(
        &mut self,
        mut lease: TransferLease<'fence, T>,
    ) -> Result<bool, TransferLease<'fence, T>> {
        if !core::ptr::eq(self.fence, lease.fence) {
            return Err(lease);
        }
        if self.fence.is_complete(lease.retire_epoch) {
            lease.released = true;
            // SAFETY: `lease` is live and uniquely owned; setting `released`
            // before calling `release_fn` prevents double release on unwind,
            // and the fence has reached `lease.retire_epoch`.
            unsafe { (lease.release_fn)(lease.ptr.cast()) };
            return Ok(true);
        }
        if self.len < CAP
            && let Some(slot) = self.entries.iter_mut().find(|slot| slot.is_none())
        {
            *slot = Some(RetiredEntry {
                ptr: lease.ptr.cast(),
                retire_epoch: lease.retire_epoch,
                release_fn: lease.release_fn,
            });
            lease.released = true;
            self.len += 1;
            return Ok(false);
        }
        Err(lease)
    }

    /// Releases every quarantined entry whose `retire_epoch` has been reached
    /// by the bound [`FenceState`], returning the number of leases reclaimed.
    pub fn drain_ready(&mut self) -> usize {
        if self.len == 0 {
            return 0;
        }
        let completed = self.fence.completed_epoch();
        let mut reclaimed = 0usize;
        for slot in &mut self.entries {
            if let Some(entry) = *slot
                && completed >= entry.retire_epoch
            {
                *slot = None;
                self.len -= 1;
                reclaimed += 1;
                // SAFETY: `entry` was moved out of a live `TransferLease` with
                // `lease.released = true`; clearing `slot` before invoking
                // `release_fn` prevents double release even on panic, and
                // `completed >= entry.retire_epoch` confirms fence completion.
                unsafe { (entry.release_fn)(entry.ptr) };
            }
        }
        reclaimed
    }

    /// Calls [`Self::drain_ready`] only if `batch` carries
    /// [`WakeEvent::DeviceFenceReady`], leaving sibling event bits untouched.
    #[inline]
    pub fn drain_on_batch(&mut self, batch: WakeBatch) -> usize {
        if batch.has_event(WakeEvent::DeviceFenceReady) {
            self.drain_ready()
        } else {
            0
        }
    }
}

impl<const CAP: usize> Drop for FenceQuarantine<'_, CAP> {
    fn drop(&mut self) {
        let _ = self.drain_ready();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::sync::atomic::AtomicUsize;
    use mnemosyne_backend::MemoryBackendWrapper;
    use mnemosyne_core::StandardPolicy;

    struct CountDrop<'a>(&'a AtomicUsize);

    impl Drop for CountDrop<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn fence_epoch_next_and_ordering() {
        assert_eq!(FenceEpoch::ZERO.get(), 0);
        assert_eq!(FenceEpoch::ZERO.next(), Some(FenceEpoch::new(1)));
        assert_eq!(FenceEpoch::new(u64::MAX).next(), None);
        assert!(FenceEpoch::new(2) > FenceEpoch::new(1));
    }

    #[test]
    fn fence_gated_retirement_waits_for_device_fence_ready_and_epoch() {
        let fence = FenceState::new();
        let mask = ShardWakeMask::new();
        let drops = AtomicUsize::new(0);
        let mut quarantine = FenceQuarantine::<4>::new(&fence);
        assert_eq!(quarantine.capacity(), 4);
        assert!(quarantine.is_empty());

        let lease = TransferLease::try_alloc::<StandardPolicy, MemoryBackendWrapper>(
            CountDrop(&drops),
            MemoryDomainId::HOST_UNIFIED,
            &fence,
            FenceEpoch::new(3),
        )
        .expect("transfer lease alloc failed");
        assert!(!lease.is_fence_complete());

        assert!(!quarantine.retire(lease).expect("retire fits"));
        assert_eq!(quarantine.len(), 1);
        assert!(!quarantine.is_empty());
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // Non-fence wake event must not drain quarantined entries.
        assert!(mask.signal_event(WakeEvent::DecayDue));
        let non_fence_batch = mask.take_events();
        assert_eq!(quarantine.drain_on_batch(non_fence_batch), 0);
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // Advancing below the target epoch signals readiness but keeps the lease parked.
        assert!(mask.signal_event(WakeEvent::DecayDue));
        assert_eq!(
            fence.signal_complete(FenceEpoch::new(2), Some(&mask)),
            FenceEpoch::new(2)
        );
        let early_batch = mask.take_events();
        assert!(early_batch.has_event(WakeEvent::DeviceFenceReady));
        assert!(early_batch.has_event(WakeEvent::DecayDue));
        assert_eq!(quarantine.drain_on_batch(early_batch), 0);
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // Non-advancing epoch must not regress or emit a wake event.
        assert_eq!(
            fence.signal_complete(FenceEpoch::new(1), Some(&mask)),
            FenceEpoch::new(2)
        );
        assert!(mask.take_events().is_empty());

        // Reaching target epoch + DeviceFenceReady drains and drops exactly once.
        assert_eq!(
            fence.signal_complete(FenceEpoch::new(3), Some(&mask)),
            FenceEpoch::new(3)
        );
        let ready_batch = mask.take_events();
        assert!(ready_batch.has_event(WakeEvent::DeviceFenceReady));
        assert_eq!(quarantine.drain_on_batch(ready_batch), 1);
        assert!(quarantine.is_empty());
        assert_eq!(drops.load(Ordering::SeqCst), 1);

        // Repeated drains and quarantine drop must never double-drop.
        assert_eq!(quarantine.drain_ready(), 0);
        drop(quarantine);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn retire_releases_immediately_when_fence_already_complete() {
        let fence = FenceState::new();
        let _ = fence.advance(FenceEpoch::new(5));
        let drops = AtomicUsize::new(0);
        let mut quarantine = FenceQuarantine::<2>::new(&fence);

        let lease = TransferLease::try_alloc::<StandardPolicy, MemoryBackendWrapper>(
            CountDrop(&drops),
            MemoryDomainId::HOST_UNIFIED,
            &fence,
            FenceEpoch::new(4),
        )
        .expect("transfer lease alloc failed");
        assert!(lease.is_fence_complete());
        assert!(quarantine.retire(lease).expect("retire succeeds"));
        assert!(quarantine.is_empty());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn transfer_lease_moves_zero_copy_across_thread_spawn() {
        static FENCE: FenceState = FenceState::new();
        let epoch = FenceEpoch::new(1);
        let lease = TransferLease::try_alloc::<StandardPolicy, MemoryBackendWrapper>(
            [7_u64; 8],
            MemoryDomainId::HOST_UNIFIED,
            &FENCE,
            epoch,
        )
        .expect("transfer lease alloc failed");
        let before_addr = lease.as_ptr() as usize;
        assert_eq!(
            lease.requested_bytes().get(),
            core::mem::size_of::<[u64; 8]>()
        );
        assert_eq!(
            lease.alignment().as_usize(),
            core::mem::align_of::<[u64; 8]>()
        );

        let after_addr = std::thread::spawn(move || {
            let mut moved = lease;
            moved.get_mut()[0] = 42;
            let addr = moved.as_ptr() as usize;
            assert_eq!(moved.get()[0], 42);
            assert_eq!(moved.as_ref()[0], 42);
            assert_eq!(moved.domain(), MemoryDomainId::HOST_UNIFIED);
            assert_eq!(moved.retire_epoch(), epoch);
            let _ = FENCE.advance(epoch);
            moved.try_release().expect("completed fence must release");
            addr
        })
        .join()
        .expect("worker thread panicked");

        assert_eq!(before_addr, after_addr);
    }

    #[test]
    fn quarantine_full_returns_lease_intact() {
        let fence = FenceState::new();
        let mut quarantine = FenceQuarantine::<1>::new(&fence);
        let first = TransferLease::try_alloc::<StandardPolicy, MemoryBackendWrapper>(
            11_u64,
            MemoryDomainId::HOST_UNIFIED,
            &fence,
            FenceEpoch::new(1),
        )
        .expect("first lease alloc failed");
        let second = TransferLease::try_alloc::<StandardPolicy, MemoryBackendWrapper>(
            22_u64,
            MemoryDomainId::HOST_UNIFIED,
            &fence,
            FenceEpoch::new(1),
        )
        .expect("second lease alloc failed");

        assert!(!quarantine.retire(first).expect("first fits"));
        let rejected = quarantine.retire(second).expect_err("quarantine full");
        assert_eq!(*rejected.get(), 22);
        assert_eq!(quarantine.len(), 1);

        let _ = fence.advance(FenceEpoch::new(1));
        rejected.try_release().expect("fence complete releases");
        assert_eq!(quarantine.drain_ready(), 1);
    }

    #[test]
    fn quarantine_rejects_mismatched_fence_state() {
        let fence_a = FenceState::new();
        let fence_b = FenceState::new();
        let mut quarantine = FenceQuarantine::<2>::new(&fence_a);
        let lease = TransferLease::try_alloc::<StandardPolicy, MemoryBackendWrapper>(
            99_u32,
            MemoryDomainId::HOST_UNIFIED,
            &fence_b,
            FenceEpoch::new(1),
        )
        .expect("lease alloc failed");

        let rejected = quarantine
            .retire(lease)
            .expect_err("mismatched fence must be rejected");
        assert_eq!(*rejected.get(), 99);
        assert!(quarantine.is_empty());

        let _ = fence_b.advance(FenceEpoch::new(1));
        rejected.try_release().expect("fence_b complete releases");
    }

    #[test]
    fn transfer_lease_rejects_zst_and_gates_try_release() {
        let fence = FenceState::new();
        assert!(
            TransferLease::try_alloc::<StandardPolicy, MemoryBackendWrapper>(
                (),
                MemoryDomainId::HOST_UNIFIED,
                &fence,
                FenceEpoch::new(1),
            )
            .is_none()
        );

        let drops = AtomicUsize::new(0);
        let lease = TransferLease::try_alloc::<StandardPolicy, MemoryBackendWrapper>(
            CountDrop(&drops),
            MemoryDomainId::HOST_UNIFIED,
            &fence,
            FenceEpoch::new(2),
        )
        .expect("lease alloc failed");

        let still_pending = lease
            .try_release()
            .expect_err("pending fence must refuse release");
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        let _ = fence.advance(FenceEpoch::new(2));
        still_pending
            .try_release()
            .expect("completed fence must release");
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}
