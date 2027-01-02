//! Scratch types bound to the Mnemosyne allocator.
use crate::Mnemosyne;
use mnemosyne_core::region::policy::{Bound, ConstAllocator};
// SAFETY: this unit handle has no storage. Its allocations support remote release.
unsafe impl ConstAllocator for Mnemosyne {
    const INITIAL: Self = Self;
}
// SAFETY: counting forwards allocations unchanged to the move-stable provider.
unsafe impl<A: ConstAllocator> ConstAllocator for crate::counting::CountingAllocator<A> {
    const INITIAL: Self = Self::new(A::INITIAL);
}
type Owner = Bound<Mnemosyne>;
pub use aligned_vec::{AlignedAllocError, AlignedVec, Drain, IntoIter};
pub use bank::ScratchBank;
pub use mnemosyne_arena::scratch::{
    AlignedBuf, DEFAULT_SCRATCH_ALIGN, ScratchElement, aligned_buf, default_align, element,
};
pub use pool::{MAX_POOL_SLOTS, ScratchPool};
/// Scratch storage owned by the facade allocator.
pub mod aligned_vec {
    pub use mnemosyne_arena::scratch::aligned_vec::AlignedAllocError;
    /// AlignedVec with the selected allocation policy.
    pub type AlignedVec<T> = mnemosyne_arena::scratch::aligned_vec::Vector<T, super::Owner>;
    /// Drain with the selected allocation policy.
    pub type Drain<'a, T> = mnemosyne_arena::scratch::aligned_vec::RangeDrain<'a, T, super::Owner>;
    /// IntoIter with the selected allocation policy.
    pub type IntoIter<T> = mnemosyne_arena::scratch::aligned_vec::OwningIter<T, super::Owner>;
}
/// Scratch storage owned by the facade allocator.
pub mod pool {
    pub use mnemosyne_arena::scratch::pool::MAX_POOL_SLOTS;
    /// ScratchPool with the selected allocation policy.
    pub type ScratchPool<T> = mnemosyne_arena::scratch::pool::Pool<T, super::Owner>;
}
/// Scratch storage owned by the facade allocator.
pub mod bank {
    /// ScratchBank with the selected allocation policy.
    pub type ScratchBank<T, const N: usize> =
        mnemosyne_arena::scratch::bank::Bank<T, N, super::Owner>;
}
