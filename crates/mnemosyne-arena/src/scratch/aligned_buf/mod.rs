//! Stack-resident, fixed-capacity scratch buffer.
//!
//! [`AlignedBuf`] is the zero-heap complement to
//! [`super::aligned_vec::AlignedVec`]: it stores up to `N` elements inline in
//! the struct itself, making it a zero-cost abstraction for small hot-path
//! buffers whose maximum size is known at compile time.
//!
//! # Design
//!
//! The backing store is `[MaybeUninit<T>; N]`. Only the first `len` slots are
//! initialized; unwritten slots hold unspecified bytes. [`ScratchElement`]'s
//! `Copy` super-bound means there are no destructors to run, so `clear` is a
//! single field write and `pop` / `drop` never leak resources.
//!
//! # Zero heap
//!
//! No allocator call is ever made by `AlignedBuf`'s own methods. When
//! monomorphized the optimizer can keep small instances entirely in registers
//! or a stack frame.
//!
//! # Copy
//!
//! `AlignedBuf<T, N>` is `Copy` (every `ScratchElement` is). The copy
//! includes the `len` field, so the semantics are identical to copying
//! `[T; len]`.

mod ops;
mod traits;

use crate::scratch::element::ScratchElement;
use core::mem::MaybeUninit;

/// A stack-resident, fixed-capacity buffer holding up to `N` elements of `T`.
///
/// All storage is inline — no heap allocation is ever performed. Use this
/// instead of [`super::aligned_vec::AlignedVec`] when the upper bound on
/// element count is known at compile time and fits on the stack.
///
/// # Example
///
/// ```rust
/// use mnemosyne_arena::AlignedBuf;
///
/// let mut buf = AlignedBuf::<u32, 8>::new();
/// buf.push(1);
/// buf.push(2);
/// assert_eq!(buf.as_slice(), &[1, 2]);
/// assert_eq!(buf.pop(), Some(2));
/// ```
// `ScratchElement` already requires `Copy`, so the derived bounds add no
// constraint an instantiation could fail. Deriving keeps the copy bitwise
// rather than looping over the initialized prefix.
#[derive(Clone, Copy)]
pub struct AlignedBuf<T: ScratchElement, const N: usize> {
    /// Inline storage for up to `N` elements.
    data: [MaybeUninit<T>; N],
    /// Number of initialized elements.
    len: usize,
}

#[cfg(test)]
mod tests;
