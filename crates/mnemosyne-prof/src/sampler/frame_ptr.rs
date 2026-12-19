use core::ffi::c_void;
use core::fmt;
use core::hash::{Hash, Hasher};

/// Opaque instruction pointer captured by `backtrace::trace` with its
/// provenance preserved for later resolution by `backtrace::resolve`.
///
/// Equality and hashing intentionally compare only the numeric address so
/// interner deduplication and shard selection remain identical to `[usize]`.
#[repr(transparent)]
#[derive(Copy, Clone, Debug)]
pub(super) struct FramePtr(*mut c_void);

// SAFETY: `FramePtr` performs no dereference, read, or write through its inner
// pointer; transferring or sharing it across threads cannot introduce a data
// race or aliasing violation. Callers that pass `as_ptr()` to foreign or unsafe
// APIs (such as `backtrace::resolve`) remain responsible for that API's
// preconditions.
unsafe impl Send for FramePtr {}

// SAFETY: See the `Send` safety argument above; `FramePtr` permits no reads or
// writes through the wrapped pointer.
unsafe impl Sync for FramePtr {}

const _: () = assert!(
    core::mem::size_of::<FramePtr>() == core::mem::size_of::<usize>()
        && core::mem::align_of::<FramePtr>() == core::mem::align_of::<usize>()
);

impl FramePtr {
    pub(super) const NULL: Self = Self(core::ptr::null_mut());

    #[inline]
    pub(super) const fn new(ptr: *mut c_void) -> Self {
        Self(ptr)
    }

    #[inline]
    pub(super) const fn is_null(self) -> bool {
        self.0.is_null()
    }

    #[inline]
    pub(super) const fn as_ptr(self) -> *mut c_void {
        self.0
    }

    #[inline]
    pub(super) fn addr(self) -> usize {
        self.0.addr()
    }

    #[cfg(test)]
    #[inline]
    pub(super) const fn from_test_addr(addr: usize) -> Self {
        Self(core::ptr::without_provenance_mut(addr))
    }
}

impl PartialEq for FramePtr {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.addr() == other.addr()
    }
}

impl Eq for FramePtr {}

impl Hash for FramePtr {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_usize(self.addr());
    }

    #[inline]
    fn hash_slice<H: Hasher>(data: &[Self], state: &mut H)
    where
        Self: Sized,
    {
        // Match `usize::hash_slice` (which writes the native-endian byte
        // representation through `Hasher::write`) for byte-streaming hashers
        // such as `FastHasher`, keeping slice hashing and interner shard
        // selection bit-for-bit identical to `[usize]`.
        for frame in data {
            state.write(&frame.addr().to_ne_bytes());
        }
    }
}

impl fmt::LowerHex for FramePtr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.addr(), f)
    }
}
