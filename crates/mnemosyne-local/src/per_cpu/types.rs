use core::ops::Deref;
use core::ptr::{NonNull, null_mut};
use core::sync::atomic::{AtomicPtr, Ordering};
use mnemosyne_core::constants::NUM_SIZE_CLASSES;
use std::alloc::{Layout, handle_alloc_error};

use super::state::{MAX_CACHED_BLOCKS, NUM_CPU_SLOTS};
use super::storage;

/// A lock-free block cache slot for a single CPU, protected against UAF and ABA hazards.
#[repr(align(64))]
pub struct CpuCacheSlot {
    /// Cached block pointers per size class, null meaning an empty entry.
    ///
    /// The slot is cache-line aligned so neighbouring CPUs do not contend
    /// on the same line while pushing and popping their own caches.
    pub blocks: [[AtomicPtr<u8>; MAX_CACHED_BLOCKS]; NUM_SIZE_CLASSES],
}

impl Default for CpuCacheSlot {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl CpuCacheSlot {
    /// Creates a new empty `CpuCacheSlot`.
    pub const fn new() -> Self {
        Self {
            blocks: [const { [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CACHED_BLOCKS] };
                NUM_SIZE_CLASSES],
        }
    }
}

/// Global per-CPU block cache array.
#[repr(align(64))]
pub struct PerCpuCache {
    /// One cache-line-aligned slot per CPU, indexed by CPU id.
    pub slots: [CpuCacheSlot; NUM_CPU_SLOTS],
}

impl Default for PerCpuCache {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl PerCpuCache {
    /// Creates a new empty `PerCpuCache`.
    pub const fn new() -> Self {
        Self {
            slots: [const { CpuCacheSlot::new() }; NUM_CPU_SLOTS],
        }
    }
}

/// Lazily allocated handle for the global per-CPU cache.
///
/// Each handle owns at most one published mapping. The static keeps its
/// table for the process lifetime. Dropping a local handle releases only
/// its table, never the block addresses held in the slots.
pub struct PerCpuCacheHandle {
    storage: AtomicPtr<PerCpuCache>,
}

impl PerCpuCacheHandle {
    /// Creates an uninitialized cache handle.
    pub const fn new() -> Self {
        Self {
            storage: AtomicPtr::new(null_mut()),
        }
    }

    #[inline]
    pub(super) fn try_get(&self) -> Option<&PerCpuCache> {
        let ptr = self.storage.load(Ordering::Acquire);
        // SAFETY: a non-null value was fully initialized before publication,
        // never replaced and only released on exclusive drop of this handle.
        unsafe { ptr.as_ref() }
    }

    #[inline]
    pub(super) fn try_get_or_init(&self) -> Option<&PerCpuCache> {
        self.try_get().or_else(|| self.initialize())
    }

    #[cold]
    #[inline(never)]
    fn initialize(&self) -> Option<&PerCpuCache> {
        let Some(candidate) = storage::allocate() else {
            // A racing initializer may already have succeeded. Otherwise
            // leave the handle empty so a later free can retry.
            return self.try_get();
        };
        let winner = match self.storage.compare_exchange(
            null_mut(),
            candidate.as_ptr(),
            Ordering::Release,
            Ordering::Acquire,
        ) {
            Ok(_) => candidate.as_ptr(),
            Err(published) => {
                // SAFETY: this candidate was never published or borrowed.
                unsafe { storage::release(candidate) };
                published
            }
        };
        // SAFETY: we initialized the winner or acquired it from the winning
        // thread. As in try_get, it remains live for this borrow of self.
        Some(unsafe { &*winner })
    }
}

impl Drop for PerCpuCacheHandle {
    fn drop(&mut self) {
        if let Some(base) = NonNull::new(*self.storage.get_mut()) {
            // SAFETY: exclusive access, no readers, sole owner of the winner.
            unsafe { storage::release(base) };
        }
    }
}

impl Default for PerCpuCacheHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for PerCpuCacheHandle {
    type Target = PerCpuCache;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.try_get_or_init()
            .unwrap_or_else(|| handle_alloc_error(Layout::new::<PerCpuCache>()))
    }
}
