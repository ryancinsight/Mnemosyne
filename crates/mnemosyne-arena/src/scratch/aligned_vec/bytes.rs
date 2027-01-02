//! Byte, `Pod`, and UTF-8 string views over an [`crate::scratch::AlignedVec`]'s initialized
//! prefix.
//!
//! These reinterpret what is already there and never change the length, so
//! they sit apart from the operations that do.

use super::ScratchElement;
use super::Vector;
use mnemosyne_core::region::policy::Policy;

impl<P: Policy, T: ScratchElement> Vector<T, P> {
    /// Zero-copy view of the initialized elements as raw bytes.
    ///
    /// Available with `features = ["bytemuck"]` because this method requires
    /// `T: bytemuck::Pod` — the guarantee that no byte in the element's
    /// representation is uninitialized (padding bytes are not Pod-safe).
    ///
    /// The result length is `self.len() * size_of::<T>()`.
    #[cfg(feature = "bytemuck")]
    #[inline]
    pub fn as_bytes(&self) -> &[u8]
    where
        T: bytemuck::Pod,
    {
        bytemuck::cast_slice(self.as_slice())
    }

    /// Zero-copy mutable view of the initialized elements as raw bytes.
    ///
    /// See [`as_bytes`][Self::as_bytes] for the requirements and the
    /// relationship between the returned slice length and `len()`.
    #[cfg(feature = "bytemuck")]
    #[inline]
    pub fn as_bytes_mut(&mut self) -> &mut [u8]
    where
        T: bytemuck::Pod,
    {
        bytemuck::cast_slice_mut(self.as_mut_slice())
    }

    /// Zero-copy reinterpretation of the initialized elements as a slice of
    /// a different type `U`.
    ///
    /// Available with `features = ["bytemuck"]`. Both `T` and `U` must be
    /// `bytemuck::Pod`. The call panics when `size_of::<T>() * len()` is not
    /// a multiple of `size_of::<U>()` — the same contract as
    /// `bytemuck::cast_slice`.
    ///
    /// # Use cases
    ///
    /// - View `AlignedVec<Complex32>` (interleaved re/im as f32 pairs) as
    ///   `&[f32]` for partial in-place transforms or GPU upload.
    /// - View `AlignedVec<u32>` GPU index data as `&[u8]` for zero-copy
    ///   DMA staging, without an intermediate `Vec<u8>` copy.
    #[cfg(feature = "bytemuck")]
    #[inline]
    pub fn cast_slice<U: bytemuck::Pod>(&self) -> &[U]
    where
        T: bytemuck::Pod,
    {
        bytemuck::cast_slice(self.as_slice())
    }

    /// Zero-copy mutable reinterpretation of the initialized elements as `U`.
    ///
    /// See [`cast_slice`][Self::cast_slice] for requirements and panics.
    #[cfg(feature = "bytemuck")]
    #[inline]
    pub fn cast_slice_mut<U: bytemuck::Pod>(&mut self) -> &mut [U]
    where
        T: bytemuck::Pod,
    {
        bytemuck::cast_slice_mut(self.as_mut_slice())
    }

    /// Zero-copy reinterpretation of the initialized bytes as `&[U]` using
    /// `eunomia::Pod`, returning `None` for zero-sized `U`, alignments above
    /// `DEFAULT_SCRATCH_ALIGN`, or lengths not divisible by `size_of::<U>()`.
    #[cfg(feature = "eunomia")]
    #[inline]
    pub fn cast_eunomia_slice<U: eunomia::Pod>(&self) -> Option<&[U]>
    where
        T: eunomia::Pod,
    {
        let byte_len = self.len().checked_mul(core::mem::size_of::<T>())?;
        if core::mem::size_of::<U>() == 0
            || core::mem::align_of::<U>() > super::super::DEFAULT_SCRATCH_ALIGN
            || byte_len % core::mem::size_of::<U>() != 0
        {
            return None;
        }
        let bytes: &[u8] = eunomia::layout::cast_slice(self.as_slice());
        Some(eunomia::layout::cast_slice(bytes))
    }

    /// Zero-copy mutable reinterpretation of the initialized bytes as `&mut [U]`
    /// using `eunomia::Pod`.
    #[cfg(feature = "eunomia")]
    #[inline]
    pub fn cast_eunomia_slice_mut<U: eunomia::Pod>(&mut self) -> Option<&mut [U]>
    where
        T: eunomia::Pod,
    {
        let byte_len = self.len().checked_mul(core::mem::size_of::<T>())?;
        if core::mem::size_of::<U>() == 0
            || core::mem::align_of::<U>() > super::super::DEFAULT_SCRATCH_ALIGN
            || byte_len % core::mem::size_of::<U>() != 0
        {
            return None;
        }
        let bytes: &mut [u8] = eunomia::layout::cast_slice_mut(self.as_mut_slice());
        Some(eunomia::layout::cast_slice_mut(bytes))
    }
}

/// `AlignedVec<u8>` as a `core::fmt::Write` sink.
///
/// Enables zero-allocation formatted output into an aligned buffer:
///
/// ```rust
/// use core::fmt::Write as _;
/// use mnemosyne_arena::AlignedVec;
///
/// let mut buf = AlignedVec::<u8>::with_capacity(64);
/// write!(buf, "hello {}", 42).unwrap();
/// assert_eq!(buf.as_slice(), b"hello 42");
/// ```
impl<P: Policy> core::fmt::Write for Vector<u8, P> {
    /// Appends the UTF-8 bytes of `s` to the buffer, growing if needed.
    #[inline]
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

/// Formats an `AlignedVec<u8>` as a UTF-8 string (lossy).
///
/// Non-UTF-8 bytes are replaced with the Unicode replacement character U+FFFD.
impl<P: Policy> core::fmt::Display for Vector<u8, P> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match core::str::from_utf8(self.as_slice()) {
            Ok(s) => f.write_str(s),
            Err(_) => {
                // Replace non-UTF-8 bytes with U+FFFD replacement character.
                let s = alloc::string::String::from_utf8_lossy(self.as_slice());
                f.write_str(&s)
            }
        }
    }
}

impl<P: Policy> From<&str> for Vector<u8, P> {
    /// Copies the bytes of `s` into a new buffer.
    #[inline]
    fn from(s: &str) -> Self {
        Self::from_slice(s.as_bytes())
    }
}

impl<P: Policy> Vector<u8, P> {
    /// Appends `bytes` at the next `align`-byte boundary, zero-filling any
    /// prefix padding gap, and returns the aligned start offset.
    ///
    /// Returns `None` if `align == 0`, `align` is not a power of two, or
    /// computing the padded length overflows `usize`.
    #[inline]
    pub fn extend_aligned_zeroed(&mut self, bytes: &[u8], align: usize) -> Option<usize> {
        if align == 0 || !align.is_power_of_two() {
            return None;
        }
        let start = mnemosyne_core::checked_align_up(self.len(), align)?;
        let end = start.checked_add(bytes.len())?;
        self.ensure_len(start);
        self.extend_from_slice(bytes);
        debug_assert_eq!(self.len(), end);
        Some(start)
    }

    /// Appends the bytes of `s` to the buffer.
    ///
    /// Equivalent to `self.extend_from_slice(s.as_bytes())` but named for
    /// discoverability alongside the [`From<&str>`][From] impl and the
    /// [`core::fmt::Write`] impl.
    #[inline]
    pub fn push_str(&mut self, s: &str) {
        self.extend_from_slice(s.as_bytes());
    }

    /// Interprets the initialized bytes as a UTF-8 string slice.
    ///
    /// Returns `Err` if the bytes are not valid UTF-8.
    #[inline]
    pub fn as_str(&self) -> Result<&str, core::str::Utf8Error> {
        core::str::from_utf8(self.as_slice())
    }

    /// Interprets the initialized bytes as a UTF-8 string, replacing invalid
    /// sequences with U+FFFD.
    #[inline]
    #[must_use]
    pub fn to_string_lossy(&self) -> alloc::borrow::Cow<'_, str> {
        alloc::string::String::from_utf8_lossy(self.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::super::AlignedVec;

    #[test]
    fn extend_aligned_zeroed_pads_prefix_and_rejects_invalid_align() {
        let mut buf = AlignedVec::<u8>::with_capacity(64);
        assert_eq!(buf.extend_aligned_zeroed(&[1, 2, 3], 0), None);
        assert_eq!(buf.extend_aligned_zeroed(&[1, 2, 3], 3), None);
        assert_eq!(buf.extend_aligned_zeroed(&[0xAA, 0xBB, 0xCC], 16), Some(0));
        assert_eq!(buf.len(), 3);
        let second = buf.extend_aligned_zeroed(&[0xDD, 0xEE], 16);
        assert_eq!(second, Some(16));
        assert_eq!(buf.len(), 18);
        assert!(buf.as_slice()[3..16].iter().all(|&b| b == 0));
        assert_eq!(&buf.as_slice()[16..18], &[0xDD, 0xEE]);
    }

    #[cfg(feature = "eunomia")]
    #[test]
    fn eunomia_cast_slice_and_f16_bf16_scratch_elements() {
        let mut bytes = AlignedVec::<u8>::zeroed(8);
        let floats = bytes
            .cast_eunomia_slice_mut::<f32>()
            .expect("8 bytes divisible by f32");
        floats[0] = 1.5;
        floats[1] = -2.25;
        assert_eq!(
            bytes.cast_eunomia_slice::<f32>(),
            Some(&[1.5_f32, -2.25][..])
        );
        assert!(bytes.cast_eunomia_slice::<[u8; 3]>().is_none());

        let mut f16_buf = AlignedVec::<eunomia::F16>::zeroed(4);
        f16_buf.as_mut_slice()[0] = eunomia::F16::from_f32(3.0);
        assert_eq!(f16_buf.as_slice()[0].to_f32(), 3.0);

        let mut bf16_buf = AlignedVec::<eunomia::Bf16>::zeroed(4);
        bf16_buf.as_mut_slice()[0] = eunomia::Bf16::from_f32(4.0);
        assert_eq!(bf16_buf.as_slice()[0].to_f32(), 4.0);
    }
}
