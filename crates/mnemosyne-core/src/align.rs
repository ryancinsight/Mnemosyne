//! Alignment, kept distinct from a byte length.
//!
//! `core::mem::Alignment` is still unstable on the 1.97 toolchain
//! (`ptr_alignment_type`, and `new_unchecked` is not a stable `const fn`).
//! This newtype is the stand-in until that type stabilises. It is not a unit:
//! aequitas does not own pointer alignment.

use core::fmt;

/// A non-zero power-of-two alignment, in bytes.
#[repr(transparent)]
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Align(usize);

impl Align {
    /// `bytes` when it is a non-zero power of two.
    #[inline(always)]
    #[must_use]
    pub const fn new(bytes: usize) -> Option<Self> {
        if bytes.is_power_of_two() {
            Some(Self(bytes))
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
        Self(bytes)
    }

    /// The alignment in bytes.
    #[inline(always)]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0
    }
}

impl fmt::Debug for Align {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "align {}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::Align;

    #[test]
    fn align_accepts_powers_of_two_and_rejects_the_rest() {
        assert_eq!(Align::new(16).map(Align::as_usize), Some(16));
        assert_eq!(Align::new(1).map(Align::as_usize), Some(1));
        assert!(Align::new(0).is_none());
        assert!(Align::new(24).is_none());
    }
}
