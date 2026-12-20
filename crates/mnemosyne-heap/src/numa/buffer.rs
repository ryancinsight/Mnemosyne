//! Owning page-granular NUMA mapping with uniform backend release.

use super::{FIRST_TOUCH_STRIDE, NumaError};
use core::alloc::Layout;
use core::mem::{ManuallyDrop, MaybeUninit};
use core::num::NonZeroUsize;
use core::ptr::NonNull;
use mnemosyne_backend::DefaultBackend;
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::align::checked_align_up;

/// Page-aligned owning memory buffer released uniformly via `DefaultBackend`.
///
/// Always carries an OS-page-aligned payload pointer `as_ptr()` and releases
/// the backing mapping on drop through [`DefaultBackend::deallocate`] on every
/// platform (eliminating the Windows `VirtualFree` vs `dealloc` ambiguity).
pub struct NumaBuffer {
    raw: NonNull<u8>,
    ptr: NonNull<u8>,
    requested_len: usize,
    mapped_len: usize,
}

// SAFETY: `NumaBuffer` exclusively owns its backing OS mapping and exposes
// byte storage only through `&self`/`&mut self`, matching `Box<[MaybeUninit<u8>]>`.
unsafe impl Send for NumaBuffer {}
// SAFETY: Shared references expose only `&[MaybeUninit<u8>]` and immutable
// pointer/length accessors with no interior mutability.
unsafe impl Sync for NumaBuffer {}

impl NumaBuffer {
    /// Allocates a page-granular buffer satisfying `layout` via `DefaultBackend`.
    ///
    /// Returns the buffer alongside its page-rounded policy length `aligned_len`.
    pub(crate) fn allocate_page_granular(layout: Layout) -> Result<(Self, usize), NumaError> {
        let req = layout.size();
        let oom = NumaError::Allocation {
            requested_bytes: req,
        };
        if req == 0 {
            return Err(oom);
        }
        let page_size = mnemosyne_arena::numa::os_page_size().unwrap_or(FIRST_TOUCH_STRIDE);
        let aligned_len = checked_align_up(req, page_size).ok_or(oom)?;
        let align = layout.align();
        let mapped_len = if align <= page_size {
            aligned_len
        } else {
            aligned_len.checked_add(align).ok_or(oom)?
        };
        // SAFETY: `mapped_len` is non-zero and a multiple of `page_size` (since
        // `align > page_size` is a power-of-two multiple of `page_size`).
        let raw_ptr = unsafe { DefaultBackend::allocate(mapped_len) };
        let raw = NonNull::new(raw_ptr).ok_or(oom)?;
        let ptr = if align <= page_size {
            raw
        } else {
            let aligned_addr = checked_align_up(raw.addr().get(), align)
                .and_then(NonZeroUsize::new)
                .ok_or_else(|| {
                    // OS unmap failure cannot be recovered on rollback.
                    // SAFETY: `raw` was just returned by `DefaultBackend::allocate(mapped_len)`.
                    let _released = unsafe { DefaultBackend::deallocate(raw.as_ptr(), mapped_len) };
                    oom
                })?;
            raw.with_addr(aligned_addr)
        };
        Ok((
            Self {
                raw,
                ptr,
                requested_len: req,
                mapped_len,
            },
            aligned_len,
        ))
    }

    /// Wraps an already-allocated backend-compatible raw mapping.
    #[cfg(target_os = "windows")]
    pub(crate) const fn from_raw_mapping(
        raw: NonNull<u8>,
        ptr: NonNull<u8>,
        requested_len: usize,
        mapped_len: usize,
    ) -> Self {
        Self {
            raw,
            ptr,
            requested_len,
            mapped_len,
        }
    }

    /// Unwraps this buffer without dropping the backing mapping.
    pub(crate) fn into_raw_parts(self) -> (NonNull<u8>, NonNull<u8>, usize, usize) {
        let this = ManuallyDrop::new(self);
        (this.raw, this.ptr, this.requested_len, this.mapped_len)
    }

    /// Returns the page-aligned payload pointer.
    #[inline]
    #[must_use]
    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    /// Returns the non-null page-aligned payload pointer.
    #[inline]
    #[must_use]
    pub const fn as_non_null(&self) -> NonNull<u8> {
        self.ptr
    }

    /// Returns the originally requested payload length in bytes.
    #[inline]
    #[must_use]
    pub const fn len(&self) -> usize {
        self.requested_len
    }

    /// Returns `true` when the requested length is zero.
    #[inline]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.requested_len == 0
    }

    /// Returns the total OS mapping length released on drop.
    #[inline]
    #[must_use]
    pub const fn mapped_len(&self) -> usize {
        self.mapped_len
    }

    /// Views the payload as uninitialized bytes without faulting pages.
    #[inline]
    #[must_use]
    pub fn as_uninit_slice(&self) -> &[MaybeUninit<u8>] {
        // SAFETY: `self.ptr` owns at least `self.requested_len` mapped bytes.
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr().cast(), self.requested_len) }
    }

    /// Views the payload mutably as uninitialized bytes.
    #[inline]
    #[must_use]
    pub fn as_uninit_slice_mut(&mut self) -> &mut [MaybeUninit<u8>] {
        // SAFETY: `&mut self` grants exclusive access to `self.requested_len` mapped bytes.
        unsafe { core::slice::from_raw_parts_mut(self.ptr.as_ptr().cast(), self.requested_len) }
    }
}

impl Drop for NumaBuffer {
    fn drop(&mut self) {
        // OS unmap failure cannot be recovered during drop.
        // SAFETY: `self.raw` and `self.mapped_len` come from `DefaultBackend::allocate`
        // (or Windows `VirtualAllocExNuma`, released via `VirtualFree(MEM_RELEASE)`).
        let _released = unsafe { DefaultBackend::deallocate(self.raw.as_ptr(), self.mapped_len) };
    }
}
