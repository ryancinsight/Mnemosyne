//! Alignment, kept distinct from a byte length.
//!
//! `core::mem::Alignment` is still unstable on the 1.97 toolchain
//! (`ptr_alignment_type`, and `new_unchecked` is not a stable `const fn`).
//! This newtype is the stand-in until that type stabilises. It is not a unit:
//! aequitas does not own pointer alignment.

use core::fmt;
use core::num::NonZeroUsize;

/// A non-zero power-of-two alignment, in bytes.
#[repr(transparent)]
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Align(NonZeroUsize);

const _: () = assert!(core::mem::size_of::<Option<Align>>() == core::mem::size_of::<Align>());

impl Align {
    /// Minimum alignment for WGPU buffer copies (4 bytes).
    pub const GPU_COPY: Self = Self(NonZeroUsize::new(4).unwrap());

    /// Minimum alignment for GPU storage buffer bindings (16 bytes).
    pub const GPU_STORAGE: Self = Self(NonZeroUsize::new(16).unwrap());

    /// CPU cache-line / AVX-512 alignment (64 bytes).
    pub const CACHE_LINE: Self = Self(NonZeroUsize::new(64).unwrap());

    /// Minimum alignment for GPU uniform buffer dynamic offsets (256 bytes).
    pub const GPU_UNIFORM: Self = Self(NonZeroUsize::new(256).unwrap());

    /// `bytes` when it is a non-zero power of two.
    #[inline(always)]
    #[must_use]
    pub const fn new(bytes: usize) -> Option<Self> {
        let Some(non_zero) = NonZeroUsize::new(bytes) else {
            return None;
        };
        if non_zero.is_power_of_two() {
            Some(Self(non_zero))
        } else {
            None
        }
    }

    /// An alignment already known to be a non-zero power of two.
    ///
    /// # Safety
    ///
    /// `bytes` must be a non-zero power of two. Zero is not a power of two,
    /// so a failed [`Self::new`] is the safe form of this constructor.
    #[inline(always)]
    #[must_use]
    pub const unsafe fn new_unchecked(bytes: usize) -> Self {
        // SAFETY: caller guarantees `bytes` is a non-zero power of two.
        Self(unsafe { NonZeroUsize::new_unchecked(bytes) })
    }

    /// The non-zero alignment in bytes.
    #[inline(always)]
    #[must_use]
    pub const fn as_non_zero(self) -> NonZeroUsize {
        self.0
    }

    /// The alignment in bytes.
    #[inline(always)]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0.get()
    }

    /// Rounds `addr` up to this alignment boundary, returning `None` on overflow.
    #[inline(always)]
    #[must_use]
    pub const fn align_up(self, addr: usize) -> Option<usize> {
        checked_align_up(addr, self.0.get())
    }

    /// Rounds a 64-bit device offset/size up to this alignment boundary,
    /// returning `None` on overflow.
    #[inline(always)]
    #[must_use]
    pub const fn align_up_u64(self, addr: u64) -> Option<u64> {
        checked_align_up_u64(addr, self.0.get() as u64)
    }
}

/// Align a 64-bit device address or byte size up to `align`, returning `None`
/// on overflow.
///
/// # Invariants
///
/// `align` must be zero (returns `Some(addr)`) or a power of two.
#[inline(always)]
#[must_use]
pub const fn checked_align_up_u64(addr: u64, align: u64) -> Option<u64> {
    debug_assert!(
        align == 0 || align.is_power_of_two(),
        "align must be a power of two"
    );
    if align == 0 {
        return Some(addr);
    }
    let offset = align - 1;
    if let Some(sum) = addr.checked_add(offset) {
        Some(sum & !offset)
    } else {
        None
    }
}

/// Align an address up to a given alignment boundary, returning `None` on overflow.
///
/// # Invariants
///
/// `align` must be zero (returns `Some(addr)`) or a power of two.
#[inline(always)]
#[must_use]
pub const fn checked_align_up(addr: usize, align: usize) -> Option<usize> {
    debug_assert!(
        align == 0 || align.is_power_of_two(),
        "align must be a power of two"
    );
    if align == 0 {
        return Some(addr);
    }
    let offset = align - 1;
    if let Some(sum) = addr.checked_add(offset) {
        Some(sum & !offset)
    } else {
        None
    }
}

impl fmt::Debug for Align {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "align {}", self.0.get())
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroUsize;

    use super::{Align, checked_align_up, checked_align_up_u64};

    #[test]
    fn align_accepts_powers_of_two_and_rejects_the_rest() {
        assert_eq!(Align::new(16).map(Align::as_usize), Some(16));
        assert_eq!(
            Align::new(16).map(Align::as_non_zero),
            NonZeroUsize::new(16)
        );
        assert_eq!(Align::new(1).map(Align::as_usize), Some(1));
        assert!(Align::new(0).is_none());
        assert!(Align::new(24).is_none());
    }

    #[test]
    fn checked_align_up_rounds_and_checks_overflow() {
        assert_eq!(checked_align_up(13, 0), Some(13));
        assert_eq!(checked_align_up(0, 16), Some(0));
        assert_eq!(checked_align_up(16, 16), Some(16));
        assert_eq!(checked_align_up(17, 16), Some(32));
        assert_eq!(checked_align_up(usize::MAX, 16), None);
        assert_eq!(checked_align_up(usize::MAX - 14, 16), None);
        assert_eq!(
            Align::new(64).and_then(|align| align.align_up(65)),
            Some(128)
        );
    }

    #[test]
    fn gpu_constants_and_checked_align_up_u64() {
        assert_eq!(Align::GPU_COPY.as_usize(), 4);
        assert_eq!(Align::GPU_STORAGE.as_usize(), 16);
        assert_eq!(Align::CACHE_LINE.as_usize(), 64);
        assert_eq!(Align::GPU_UNIFORM.as_usize(), 256);

        assert_eq!(checked_align_up_u64(13, 0), Some(13));
        assert_eq!(checked_align_up_u64(0, 256), Some(0));
        assert_eq!(checked_align_up_u64(256, 256), Some(256));
        assert_eq!(checked_align_up_u64(257, 256), Some(512));
        assert_eq!(checked_align_up_u64(u64::MAX, 256), None);
        assert_eq!(checked_align_up_u64(u64::MAX - 254, 256), None);
        assert_eq!(Align::GPU_UNIFORM.align_up_u64(1), Some(256));
        assert_eq!(Align::GPU_STORAGE.align_up_u64(17), Some(32));
        assert_eq!(Align::GPU_COPY.align_up_u64(5), Some(8));
    }
}
