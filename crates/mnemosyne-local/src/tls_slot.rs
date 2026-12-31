//! Thread-local allocator slot selection and re-entrancy guarantees.
//!
//! This layer owns `LocalAllocatorSlot<B>` — the per-thread cache plus its
//! re-entrancy guard. The DIP boundary traits (`PolicySlotSelection<B>` and
//! `LocalAllocatorSelector<B>`) live in [`crate::selector_traits`] and are
//! also exported at the crate root.

/// Deprecated path: use [`crate::selector_traits::PolicySlotSelection`] (also
/// `mnemosyne_local::PolicySlotSelection`) and
/// [`crate::selector_traits::LocalAllocatorSelector`] (also
/// `mnemosyne_local::LocalAllocatorSelector`).
///
/// These `tls_slot` re-exports were kept for backwards compatibility and are
/// removed in Mnemosyne 0.19.0. Rust has no stable way to attach
/// `#[deprecated]` to a re-exported trait (an attribute on `pub use` warns no
/// one, and a wrapper trait would be a different trait that existing `impl`s
/// stop satisfying), so this notice is the warning: the rest of the workspace
/// already uses the canonical paths.
pub use crate::selector_traits::{LocalAllocatorSelector, PolicySlotSelection};

use crate::ThreadAllocator;
use mnemosyne_arena::HasSegmentPool;

#[cfg(all(windows, target_arch = "x86_64", not(miri), feature = "std_tls"))]
std::thread_local! {
    static ACTIVE_OWNER_SLOT: core::cell::Cell<*mut core::ffi::c_void> =
        const { core::cell::Cell::new(core::ptr::null_mut()) };
}

#[cfg(all(windows, target_arch = "x86_64", not(miri), feature = "std_tls"))]
struct ActiveOwnerSlotGuard(*mut core::ffi::c_void);

#[cfg(all(windows, target_arch = "x86_64", not(miri), feature = "std_tls"))]
impl ActiveOwnerSlotGuard {
    #[inline(always)]
    fn enter(slot_ptr: *mut core::ffi::c_void) -> Self {
        let prev = ACTIVE_OWNER_SLOT.with(|cell| {
            let prev = cell.get();
            cell.set(slot_ptr);
            prev
        });
        Self(prev)
    }
}

#[cfg(all(windows, target_arch = "x86_64", not(miri), feature = "std_tls"))]
impl Drop for ActiveOwnerSlotGuard {
    #[inline(always)]
    fn drop(&mut self) {
        ACTIVE_OWNER_SLOT.with(|cell| cell.set(self.0));
    }
}

/// Returns the active full-provenance `LocalAllocatorSlot` pointer if its
/// address matches `alloc_addr` (offset-0 invariant), or null otherwise.
#[cfg(all(windows, target_arch = "x86_64", not(miri), feature = "std_tls"))]
#[inline(always)]
pub(crate) fn active_owner_slot_for(alloc_addr: usize) -> *mut core::ffi::c_void {
    ACTIVE_OWNER_SLOT.with(|cell| {
        let ptr = cell.get();
        if ptr.addr() == alloc_addr {
            ptr
        } else {
            core::ptr::null_mut()
        }
    })
}

/// Per-thread allocator cache plus reentrancy guard.
///
/// Keeping the guard and cache in a single TLS object makes the allocation
/// fast path pay one thread-local lookup instead of first looking up the guard
/// and then the allocator cache. The guard still enforces the same exclusive
/// borrowing contract as the former split TLS keys.
#[doc(hidden)]
/// `repr(C)` with `allocator` first is load-bearing, not cosmetic.
///
/// The TLS fast paths cache one pointer, and that same address is the segment
/// **owner token** compared by `SegmentOwner::matches` on every free. The
/// re-entrancy gate must be reachable from that cached pointer, but it cannot
/// live *inside* `ThreadAllocator` (see `is_allocating` below). Fixing the
/// allocator at offset 0 makes the slot address and the allocator address the
/// same value, so the cache can hold a slot-provenanced pointer — reaching the
/// gate — while every owner-token comparison sees the identical value it saw
/// before. `SLOT_ALLOCATOR_AT_OFFSET_ZERO` fails the build if that stops
/// holding.
#[repr(C)]
pub struct LocalAllocatorSlot<B: HasSegmentPool> {
    allocator: core::cell::UnsafeCell<ThreadAllocator<B>>,
    /// Re-entrancy gate for `allocator`.
    ///
    /// A *sibling* of the allocator rather than a field inside it. The flag
    /// decides whether forming `&mut ThreadAllocator` is legal, so it cannot
    /// live in the memory that borrow covers: on a re-entrant call the outer
    /// `&mut` is live and strongly protected, and a protected borrow excludes
    /// every access through another tag — including a read of one field.
    /// Testing the flag inside the allocator therefore commits the exact
    /// aliasing it exists to reject, which is what Miri reported from
    /// `unguarded_fast_path_rejects_reentrant_borrow`. As a sibling it lies
    /// outside the borrowed range and can always be read.
    is_allocating: core::cell::Cell<bool>,
    /// One-shot flag recording whether this thread's exit-reclamation sentinel
    /// has been registered. Only the `#[thread_local]` fast path needs it: a
    /// `#[thread_local]` static is not dropped on thread teardown, so the first
    /// hot-path access arms a `std::thread_local!` `Drop` sentinel exactly once.
    /// Placed ahead of `os_key` so both `Cell<bool>` flags share one word on
    /// 64-bit targets.
    #[cfg(nightly_tls_active)]
    pub(crate) exit_state: core::cell::Cell<u8>,
    pub(crate) os_key: core::cell::Cell<mnemosyne_core::os_tls::OsTlsKey>,
    /// Teardown hook registered by `CachedCellTls` to null out the fast-path
    /// pointer cache cell when this slot drops, preventing a dangling pointer
    /// on late thread-local destructor allocations.
    pub(crate) clear_cache: core::cell::Cell<Option<fn()>>,
    /// Teardown hook clearing the `#[thread_local]` quick pointer cache when
    /// `ThreadExitReclaim` drops, preventing late TLS destructors from
    /// allocating into a torn-down slot.
    #[cfg(nightly_tls_active)]
    pub(crate) clear_quick: core::cell::Cell<Option<fn()>>,
}

#[cfg(nightly_tls_active)]
const EXIT_UNARMED: u8 = 0;
#[cfg(nightly_tls_active)]
const EXIT_ARMED: u8 = 1;
#[cfg(nightly_tls_active)]
const EXIT_TORN_DOWN: u8 = 2;

/// Panic-safe RAII guard around `LocalAllocatorSlot::set_allocating(true/false)`.
pub(crate) struct AllocGateGuard<B: HasSegmentPool> {
    slot_ptr: *mut core::ffi::c_void,
    _marker: core::marker::PhantomData<B>,
}

impl<B: HasSegmentPool> AllocGateGuard<B> {
    /// Raises the gate and returns a guard that lowers it on drop.
    ///
    /// # Safety
    ///
    /// `slot_ptr` must satisfy [`LocalAllocatorSlot::gate`] and remain live
    /// until this guard drops.
    #[inline(always)]
    pub(crate) unsafe fn enter(slot_ptr: *mut core::ffi::c_void) -> Self {
        // SAFETY: forwarded to caller contract.
        unsafe { LocalAllocatorSlot::<B>::set_allocating(slot_ptr, true) };
        Self {
            slot_ptr,
            _marker: core::marker::PhantomData,
        }
    }
}

impl<B: HasSegmentPool> Drop for AllocGateGuard<B> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: slot remains live for the guard's lifetime per `enter`'s contract.
        unsafe { LocalAllocatorSlot::<B>::set_allocating(self.slot_ptr, false) };
    }
}

impl<B: HasSegmentPool> Default for LocalAllocatorSlot<B> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<B: HasSegmentPool> LocalAllocatorSlot<B> {
    /// Pins the layout the owner-token identity depends on.
    ///
    /// If `allocator` ever stops being at offset 0, the cached slot pointer and
    /// the allocator address diverge, every `SegmentOwner::matches` on the free
    /// path starts failing, and self-frees silently misroute as cross-thread
    /// frees. That is a correctness bug with no memory-safety symptom, so it is
    /// caught at compile time instead.
    const SLOT_ALLOCATOR_AT_OFFSET_ZERO: () = assert!(
        core::mem::offset_of!(Self, allocator) == 0,
        "LocalAllocatorSlot::allocator must stay at offset 0: the TLS cache holds one          pointer that is both the slot address and the segment owner token"
    );

    /// Borrows only the re-entrancy gate's own byte from a cached slot pointer.
    ///
    /// The `&raw` place projection is load-bearing. Forming a `&Self` here and
    /// reading the field through it would retag the *whole* slot, allocator
    /// included — and the gate exists precisely to be readable while a
    /// `&mut ThreadAllocator` derived from this slot is live and protected, so
    /// that overlap is the very aliasing it is meant to detect. Projecting
    /// through a raw place creates no intermediate reference, so the retag
    /// covers one byte outside the allocator's range.
    ///
    /// # Safety
    ///
    /// `ptr` must be the address of a live `LocalAllocatorSlot` of this thread,
    /// as produced by [`LocalAllocatorSlot::allocator_ptr`] (which, by the
    /// offset-0 invariant above, is also the slot address).
    #[inline(always)]
    unsafe fn gate<'a>(ptr: *mut core::ffi::c_void) -> &'a core::cell::Cell<bool> {
        const { Self::SLOT_ALLOCATOR_AT_OFFSET_ZERO };
        let slot = ptr.cast::<Self>();
        // SAFETY: caller guarantees `ptr` is this thread's live slot address;
        // the projection reads no memory and yields a pointer to the gate.
        let gate = unsafe { &raw const (*slot).is_allocating };
        // SAFETY: the gate is a live `Cell<bool>` inside that slot, and the slot
        // is thread-affine, so a shared borrow of it cannot race.
        unsafe { &*gate }
    }

    /// Reads the re-entrancy gate without borrowing the allocator.
    ///
    /// # Safety
    ///
    /// Same contract as [`LocalAllocatorSlot::gate`].
    #[inline(always)]
    pub unsafe fn is_allocating(ptr: *mut core::ffi::c_void) -> bool {
        // SAFETY: forwarded to the caller.
        unsafe { Self::gate(ptr) }.get()
    }

    /// Raises or lowers the re-entrancy gate.
    ///
    /// Callers that hand out a `&mut ThreadAllocator` themselves — rather than
    /// going through [`LocalAllocatorSlot::with_allocator`] — must bracket that
    /// borrow with this.
    ///
    /// # Safety
    ///
    /// Same contract as [`LocalAllocatorSlot::gate`].
    #[inline(always)]
    pub unsafe fn set_allocating(ptr: *mut core::ffi::c_void, value: bool) {
        // SAFETY: forwarded to the caller.
        unsafe { Self::gate(ptr) }.set(value);
    }

    /// Borrows the allocator cache exclusively from a cached slot pointer.
    ///
    /// Sound only while the gate reads `false`; callers check it first.
    ///
    /// # Safety
    ///
    /// Same contract as [`LocalAllocatorSlot::gate`], and no other borrow of
    /// this thread's allocator cache may be live.
    #[inline(always)]
    pub unsafe fn allocator_mut<'a>(ptr: *mut core::ffi::c_void) -> &'a mut ThreadAllocator<B> {
        const { Self::SLOT_ALLOCATOR_AT_OFFSET_ZERO };
        // SAFETY: the allocator sits at offset 0 of the slot (asserted above),
        // so the slot address is the cache address, and the caller guarantees
        // both liveness and the absence of any other live borrow. The retag
        // covers the allocator's range only, leaving the gate byte untouched.
        unsafe { &mut *ptr.cast::<ThreadAllocator<B>>() }
    }

    /// Creates an empty per-thread allocator slot.
    pub const fn new() -> Self {
        Self {
            allocator: core::cell::UnsafeCell::new(ThreadAllocator::new()),
            is_allocating: core::cell::Cell::new(false),
            os_key: core::cell::Cell::new(mnemosyne_core::os_tls::NO_KEY),
            clear_cache: core::cell::Cell::new(None),
            #[cfg(nightly_tls_active)]
            exit_state: core::cell::Cell::new(EXIT_UNARMED),
            #[cfg(nightly_tls_active)]
            clear_quick: core::cell::Cell::new(None),
        }
    }

    /// Runs `f` with exclusive access to the per-thread allocator cache.
    ///
    /// Returns `None` when the current thread already holds the allocator
    /// guard, preserving the re-entrant fallback path without exposing the
    /// internal `UnsafeCell` to macro expansion sites.
    /// # Safety
    ///
    /// Same contract as [`LocalAllocatorSlot::gate`].
    #[inline(always)]
    pub unsafe fn with_allocator<R>(
        ptr: *mut core::ffi::c_void,
        f: impl FnOnce(&mut ThreadAllocator<B>) -> R,
    ) -> Option<R> {
        // The gate is read before any allocator reference exists: it lives
        // beside the allocator, not inside it, precisely so this check cannot
        // touch memory an outer borrow protects.
        // SAFETY: forwarded to the caller.
        if unsafe { Self::is_allocating(ptr) } {
            return None;
        }
        // SAFETY: forwarded to the caller; `_gate` clears the flag on unwind too.
        let _gate = unsafe { AllocGateGuard::<B>::enter(ptr) };
        // SAFETY: this slot is thread-affine, so no other thread can reach the
        // cache, and the gate above rejected nested access on this thread
        // before any second mutable reference could be created.
        let alloc = unsafe { Self::allocator_mut(ptr) };
        #[cfg(all(windows, target_arch = "x86_64", not(miri), feature = "std_tls"))]
        let _owner_guard = ActiveOwnerSlotGuard::enter(ptr);
        let result = f(alloc);
        Some(result)
    }

    /// Runs `f` with `&mut` access to the cache **without** arming the
    /// re-entrancy guard, returning `None` when a guarded operation is already
    /// in progress on this thread.
    ///
    /// This is the sound primitive behind the guard-free small-allocation fast
    /// path. It still reads the gate, so it can never hand out a second
    /// `&mut ThreadAllocator` while a guarded borrow is live — it simply skips
    /// the `set(true)`/`set(false)` writes that bracket [`with_allocator`].
    /// Because it does not arm the guard, the borrow it creates is only sound
    /// if `f` performs no operation that can re-enter the allocator (no segment
    /// acquisition, no backend call, no foreign callback). Callers use it for
    /// the active-page free-list pop, which touches only thread-local page
    /// metadata and never allocates.
    ///
    /// # Safety
    ///
    /// Same contract as [`LocalAllocatorSlot::gate`], and `f` must not,
    /// directly or transitively, invoke any allocator entry point on the
    /// current thread (which would create an aliasing `&mut` to this cache).
    #[inline(always)]
    pub unsafe fn with_allocator_unguarded<R>(
        ptr: *mut core::ffi::c_void,
        f: impl FnOnce(&mut ThreadAllocator<B>) -> R,
    ) -> Option<R> {
        // Gate first, borrow second — see `with_allocator`.
        // SAFETY: forwarded to the caller.
        if unsafe { Self::is_allocating(ptr) } {
            return None;
        }
        // SAFETY: the gate is false, so no guarded `&mut` to this cache is live
        // on this thread; the slot is thread-affine, so no other thread aliases
        // it; and the caller's `f` contract forbids re-entry, so no nested
        // `&mut` can be created while this borrow is held.
        let alloc = unsafe { Self::allocator_mut(ptr) };
        Some(f(alloc))
    }

    /// Returns the raw allocator-cache pointer used as the segment owner token.
    #[inline(always)]
    pub fn allocator_ptr(&self) -> *mut core::ffi::c_void {
        const { Self::SLOT_ALLOCATOR_AT_OFFSET_ZERO };
        // Derived from the *slot*, not from `self.allocator.get()`. Both yield
        // the same address (the offset-0 invariant), so every owner-token
        // comparison is unaffected — but only the slot-derived pointer carries
        // provenance over the whole slot, which the re-entrancy gate needs: the
        // gate is a sibling field past the allocator, and a pointer whose
        // provenance covers only the `UnsafeCell` cannot reach it. Miri rejects
        // that as a retag outside the borrow stack.
        (self as *const Self as *mut Self).cast()
    }

    /// Returns the typed cache pointer for thread-exit reclamation binding.
    #[cfg(nightly_tls_active)]
    #[inline(always)]
    pub fn cache_ptr(&self) -> *mut ThreadAllocator<B> {
        self.allocator.get()
    }
}

impl<B: HasSegmentPool> Drop for LocalAllocatorSlot<B> {
    #[inline]
    fn drop(&mut self) {
        if let Some(clear) = self.clear_cache.take() {
            clear();
        }
        let key = self.os_key.get();
        if key != mnemosyne_core::os_tls::NO_KEY {
            #[cfg(all(windows, target_arch = "x86_64", not(miri)))]
            // SAFETY: `key != NO_KEY` was set by this thread when it published
            // its allocator pointer (`os_key.set(key)`), so it is a valid
            // `TlsAlloc` key. This slot is dropped on its owning thread, so the
            // write clears the current thread's own TEB slot, severing the now-
            // dangling cached pointer to the slot being destroyed.
            unsafe {
                mnemosyne_core::os_tls::write_teb_slot(key, core::ptr::null_mut());
            }
            mnemosyne_core::os_tls::write_value(key, core::ptr::null_mut());
        }
    }
}

/// Thread-exit reclamation sentinel for the `#[thread_local]` fast cache.
///
/// A `#[thread_local]` static does not run `Drop` when its owning thread exits,
/// so the segment-reclamation logic in `ThreadAllocator::reclaim_owned_segments`
/// would never fire and every terminated worker would leak its owned segments.
/// This sentinel restores that guarantee: it is a standard `std::thread_local!`
/// value (which *is* dropped at thread exit) holding a raw pointer to the
/// thread's `#[thread_local]` allocator cache. The first hot-path access binds
/// the pointer; thread teardown invokes `Drop`, which reclaims the segments.
#[cfg(nightly_tls_active)]
#[doc(hidden)]
pub struct ThreadExitReclaim<B: HasSegmentPool> {
    slot: core::cell::Cell<*mut LocalAllocatorSlot<B>>,
}

#[cfg(nightly_tls_active)]
impl<B: HasSegmentPool> ThreadExitReclaim<B> {
    /// Creates an unbound sentinel.
    pub const fn new() -> Self {
        Self {
            slot: core::cell::Cell::new(core::ptr::null_mut()),
        }
    }

    #[inline(always)]
    pub fn bind(&self, slot: *mut LocalAllocatorSlot<B>) {
        self.slot.set(slot);
    }
}

#[cfg(nightly_tls_active)]
impl<B: HasSegmentPool> Default for ThreadExitReclaim<B> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(nightly_tls_active)]
impl<B: HasSegmentPool> Drop for ThreadExitReclaim<B> {
    fn drop(&mut self) {
        let slot = self.slot.get();
        if slot.is_null() {
            return;
        }
        // SAFETY: `slot` points to this thread's `#[thread_local]` slot, whose
        // storage outlives every `std::thread_local!` destructor on this thread.
        // Mark torn down and clear `QUICK_ALLOCATOR_PTR` before reclaiming so
        // late TLS destructors or re-entrant hooks cannot alias or allocate into
        // a torn-down slot.
        unsafe {
            (&*slot).exit_state.set(EXIT_TORN_DOWN);
            if let Some(clear) = (&*slot).clear_quick.take() {
                clear();
            }
            let slot_ptr = (&*slot).allocator_ptr();
            if !LocalAllocatorSlot::<B>::is_allocating(slot_ptr) {
                let _gate = AllocGateGuard::<B>::enter(slot_ptr);
                let cache = LocalAllocatorSlot::<B>::allocator_mut(slot_ptr);
                cache.reclaim_owned_segments();
                cache.flush_cross_thread_reclaimed();
            }
        }
    }
}

/// Registers the thread-exit reclamation sentinel on first use (idempotent).
///
/// The check reads a flag inside the `#[thread_local]` slot itself (a single
/// segment-relative load), so the steady-state hot path never touches the
/// `std::thread_local!` accessor that backs the sentinel.
#[cfg(nightly_tls_active)]
#[inline(always)]
pub fn arm_thread_exit<B: HasSegmentPool>(
    slot: &LocalAllocatorSlot<B>,
    guard: &'static std::thread::LocalKey<ThreadExitReclaim<B>>,
) {
    let _ = try_arm_thread_exit(slot, guard);
}

/// Registers the thread-exit reclamation sentinel on first use (idempotent),
/// returning `true` when the slot is armed and safe for cached fast-path access
/// or `false` if arming failed (re-entrant init) or the slot is already torn down.
#[cfg(nightly_tls_active)]
#[inline(always)]
pub fn try_arm_thread_exit<B: HasSegmentPool>(
    slot: &LocalAllocatorSlot<B>,
    guard: &'static std::thread::LocalKey<ThreadExitReclaim<B>>,
) -> bool {
    match slot.exit_state.get() {
        EXIT_ARMED => true,
        EXIT_TORN_DOWN => false,
        _ => cold_arm_thread_exit(slot, guard),
    }
}

#[cfg(nightly_tls_active)]
#[cold]
#[inline(never)]
fn cold_arm_thread_exit<B: HasSegmentPool>(
    slot: &LocalAllocatorSlot<B>,
    guard: &'static std::thread::LocalKey<ThreadExitReclaim<B>>,
) -> bool {
    let slot_ptr = (slot as *const LocalAllocatorSlot<B>).cast_mut();
    let armed = crate::tls::with_tls_init_guard(|| {
        guard.try_with(|sentinel| sentinel.bind(slot_ptr)).is_ok()
    })
    .unwrap_or(false);
    if armed {
        slot.exit_state.set(EXIT_ARMED);
    }
    armed
}
