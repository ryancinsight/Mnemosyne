//! Aligned, grow-only scratch vector whose newly grown range is zeroed so a
//! reused buffer never exposes stale data.

mod bytes;
mod convert;
mod element_ops;
mod iter;
mod length;
mod query;
mod storage;
mod traits;

pub use iter::OwningIter;
pub use storage::Vector;

use super::element::ScratchElement;

pub use length::RangeDrain;

/// AlignedVec with the selected allocation policy.
pub type AlignedVec<T> = Vector<T, crate::scratch::policy::Process>;

/// Drain with the selected allocation policy.
pub type Drain<'a, T> = RangeDrain<'a, T, crate::scratch::policy::Process>;

/// IntoIter with the selected allocation policy.
pub type IntoIter<T> = OwningIter<T, crate::scratch::policy::Process>;
