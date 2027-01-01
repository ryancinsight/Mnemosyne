use core::ops::Deref;
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use mnemosyne_backend::DefaultBackend;
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::align::checked_align_up;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, NUM_SIZE_CLASSES};

use super::state::{MAX_CACHED_BLOCKS, NUM_CPU_SLOTS};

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
/// The 720,896-byte cache table is mapped directly off-stack through
/// [`DefaultBackend`] on first use rather than via `Box::new(PerCpuCache::new())`,
/// avoiding both a 720 KiB stack frame on small-stack threads and global-allocator
/// re-entrancy from inside `dealloc` (`try_free_cpu`).
pub struct PerCpuCacheHandle {
    pub(super) storage: AtomicPtr<PerCpuCache>,
    mapped_len: AtomicUsize,
}

impl PerCpuCacheHandle {
    /// Creates an uninitialized cache handle.
    pub const fn new() -> Self {
        Self {
            storage: AtomicPtr::new(core::ptr::null_mut()),
            mapped_len: AtomicUsize::new(0),
        }
    }

    #[inline]
    pub(super) fn try_get(&self) -> Option<&PerCpuCache> {
        let ptr = self.storage.load(Ordering::Acquire);
        if ptr.is_null() {
            None
        } else {
            // SAFETY: `ptr` was installed via Release CAS after zero-initializing
            // a live, aligned `PerCpuCache` mapping that stays valid until `self` drops.
            Some(unsafe { &*ptr })
        }
    }

    #[inline]
    pub(super) fn try_get_or_init(&self) -> Option<&PerCpuCache> {
        if let Some(cache) = self.try_get() {
            return Some(cache);
        }
        self.init_slow()
    }

    #[cold]
    #[inline(never)]
    fn init_slow(&self) -> Option<&PerCpuCache> {
        let page_size = mnemosyne_arena::numa::os_page_size()
            .unwrap_or(ALLOC_PAGE_BYTES)
            .max(core::mem::align_of::<PerCpuCache>());
        let alloc_len = checked_align_up(core::mem::size_of::<PerCpuCache>(), page_size)?;
        // SAFETY: `alloc_len` is non-zero and a multiple of `page_size` (which is
        // a multiple of the OS page size).
        let raw = unsafe { DefaultBackend::allocate_unadvised(alloc_len) };
        if raw.is_null() {
            return None;
        }
        if !raw
            .addr()
            .is_multiple_of(core::mem::align_of::<PerCpuCache>())
        {
            // SAFETY: `raw` and `alloc_len` were just returned by `allocate_unadvised`.
            let _released = unsafe { DefaultBackend::deallocate(raw, alloc_len) };
            return None;
        }
        if !DefaultBackend::FRESH_MAPPINGS_ZEROED {
            // SAFETY: `raw` owns `alloc_len >= size_of::<PerCpuCache>()` writable bytes,
            // and all-zero bytes are a valid `PerCpuCache` of null `AtomicPtr` slots.
            unsafe { core::ptr::write_bytes(raw, 0, core::mem::size_of::<PerCpuCache>()) };
        }
        let fresh = raw.cast::<PerCpuCache>();
        self.mapped_len.store(alloc_len, Ordering::Relaxed);
        match self.storage.compare_exchange(
            core::ptr::null_mut(),
            fresh,
            Ordering::Release,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                // SAFETY: `fresh` is an aligned, zero-initialized `PerCpuCache`
                // mapping now owned by `self` until `Drop`.
                Some(unsafe { &*fresh })
            }
            Err(existing) => {
                // SAFETY: this thread lost the initialization race, so `raw` was
                // never published and is exclusively owned here.
                let _released = unsafe { DefaultBackend::deallocate(raw, alloc_len) };
                // SAFETY: `existing` was published by the winning thread's Release
                // CAS and acquired above, and remains valid until `self` drops.
                Some(unsafe { &*existing })
            }
        }
    }

    #[inline]
    pub(super) fn get(&self) -> &PerCpuCache {
        let Some(cache) = self.try_get_or_init() else {
            std::alloc::handle_alloc_error(core::alloc::Layout::new::<PerCpuCache>());
        };
        cache
    }
}

impl Drop for PerCpuCacheHandle {
    fn drop(&mut self) {
        let ptr = *self.storage.get_mut();
        let len = *self.mapped_len.get_mut();
        if !ptr.is_null() && len != 0 {
            // SAFETY: `ptr` and `len` came from `DefaultBackend::allocate_unadvised`
            // in `init_slow`, and `&mut self` guarantees no live references remain.
            let _released = unsafe { DefaultBackend::deallocate(ptr.cast::<u8>(), len) };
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
        self.get()
    }
}
