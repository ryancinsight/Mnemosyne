//! Segment ownership token: which thread allocator may mutate a segment.

/// Permission identity for the thread allocator that owns a segment.
///
/// This follows the GhostCell separation principle at allocator scale: segment
/// data stores an opaque ownership token, while mutation permission remains with
/// the thread-local allocator that can prove token equality. The representation
/// is a raw pointer-sized value, so checks compile to the same pointer
/// comparison as the previous untyped field.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SegmentOwner(usize);

impl SegmentOwner {
    /// No thread currently owns this segment.
    ///
    /// The null address. It is a pointer-kind token (low bit clear), so it
    /// does not compare equal to any thread id, including thread id 0.
    pub const NONE: Self = Self(0);

    /// Builds an owner token from an allocator pointer.
    ///
    /// Pointer owners keep the address. Allocator objects are aligned, so the
    /// low bit stays clear and cannot collide with [`Self::from_thread_id`].
    #[inline(always)]
    pub fn from_ptr<T>(ptr: *mut T) -> Self {
        let addr = ptr as usize;
        debug_assert!(
            addr & 1 == 0,
            "owner pointers are aligned; the low bit tags thread ids"
        );
        Self(addr)
    }

    /// Returns true when this token identifies `ptr`.
    #[inline(always)]
    pub fn matches<T>(self, ptr: *mut T) -> bool {
        self.0 == ptr as usize
    }

    /// Builds an owner token from an OS thread id.
    ///
    /// The low bit is set, so the token cannot compare equal to an aligned
    /// allocator pointer that happens to hold the same numeric id.
    #[inline(always)]
    pub fn from_thread_id(tid: u32) -> Self {
        Self(((tid as usize) << 1) | 1)
    }

    /// Returns true when this token identifies `tid`.
    #[inline(always)]
    pub fn matches_thread_id(self, tid: u32) -> bool {
        self.0 == ((tid as usize) << 1) | 1
    }

    /// The token stored in the segment's atomic owner word.
    #[inline(always)]
    pub(crate) const fn to_raw_token(self) -> usize {
        self.0
    }

    /// Rebuilds a token previously stored by [`Self::to_raw_token`].
    #[inline(always)]
    pub(crate) const fn from_raw_token(raw: usize) -> Self {
        Self(raw)
    }
}

/// Reads the current OS thread id from the Windows TEB.
///
/// On Windows x86-64 the `gs` segment base points at the running thread's TEB
/// and `gs:[0x48]` is the fixed offset of `ClientId.UniqueThread` (the OS
/// thread id). This is the single authoritative TEB thread-id read for the
/// allocator's ownership fast paths, which pair it with
/// [`SegmentOwner::from_thread_id`]/[`SegmentOwner::matches_thread_id`]. It is
/// compiled only on the target where the segment-register load is available;
/// other targets (and Miri) identify ownership by the allocator slot pointer
/// instead, so no portable fallback is defined here.
#[cfg(all(windows, target_arch = "x86_64", not(miri)))]
#[inline(always)]
pub fn current_thread_id() -> u32 {
    let val: u32;
    // SAFETY: On Windows x86_64 the `gs` segment base points at the current
    // thread's TEB, and `gs:[0x48]` is the fixed offset of
    // `ClientId.UniqueThread` (the OS thread id). The read is a single aligned
    // 32-bit load from a thread-local OS structure that is always mapped for a
    // running thread, touches no caller memory, and has no side effects
    // (`nostack`, `readonly`, `preserves_flags`), so it is sound on every
    // running thread.
    unsafe {
        core::arch::asm!(
            "mov {0:e}, gs:[0x48]",
            out(reg) val,
            options(nostack, preserves_flags, readonly)
        );
    }
    val
}

// SAFETY: `SegmentOwner` is a `#[repr(transparent)]` newtype over a plain
// `usize` ownership token (an allocator pointer's address or a thread id). It is
// a value, not a live reference — it confers no access to the pointee and is
// only ever compared for equality (`matches`/`matches_thread_id`), so moving it
// between threads (`Send`) cannot create a data race or dangling access.
unsafe impl Send for SegmentOwner {}
// SAFETY: the token is immutable plain-data (`usize`) read only via `Copy` and
// equality comparison, so shared `&SegmentOwner` access across threads (`Sync`)
// observes no mutation and no aliasing hazard.
unsafe impl Sync for SegmentOwner {}

#[cfg(test)]
mod tests {
    use super::SegmentOwner;

    #[test]
    fn pointer_and_thread_tokens_with_the_same_numeric_id_do_not_alias() {
        let address = 0x1000usize;
        let pointer = SegmentOwner::from_ptr(address as *mut u8);
        let thread = SegmentOwner::from_thread_id(address as u32);
        assert_ne!(pointer, thread);
        assert!(pointer.matches(address as *mut u8));
        assert!(thread.matches_thread_id(address as u32));
        assert!(!thread.matches(address as *mut u8));
        assert!(!pointer.matches_thread_id(address as u32));
        assert_eq!(
            pointer,
            SegmentOwner::from_raw_token(pointer.to_raw_token())
        );
        assert_eq!(thread, SegmentOwner::from_raw_token(thread.to_raw_token()));
    }

    #[test]
    fn none_matches_only_the_null_pointer() {
        assert!(SegmentOwner::NONE.matches(core::ptr::null_mut::<u8>()));
        assert!(!SegmentOwner::NONE.matches_thread_id(0));
        assert_ne!(SegmentOwner::NONE, SegmentOwner::from_thread_id(0));
    }
}
