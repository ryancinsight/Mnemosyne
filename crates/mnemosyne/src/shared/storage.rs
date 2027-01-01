//! The count makes the allocation nonempty even for a zero-sized payload.
use super::{Block, atomic::AtomicUsize};
use crate::Mnemosyne;
use core::{
    alloc::{GlobalAlloc, Layout},
    ptr::NonNull,
};

#[inline]
pub(super) fn allocate<T>(value: T) -> NonNull<Block<T>> {
    let layout = Layout::new::<Block<T>>();
    // SAFETY: Block includes an AtomicUsize and has a nonzero valid layout.
    let raw = unsafe { Mnemosyne.alloc(layout) };
    let ptr = NonNull::new(raw)
        .unwrap_or_else(|| alloc::alloc::handle_alloc_error(layout))
        .cast::<Block<T>>();
    // SAFETY: the fresh allocation is exclusive and aligned for Block<T>.
    unsafe {
        ptr.write(Block {
            strong: AtomicUsize::new(1),
            value,
        })
    };
    ptr
}

/// Release storage after payload drop, including on unwind.
///
/// # Safety
/// The caller must hold the unique final release of a live provider block.
#[inline]
pub(super) unsafe fn destroy<T>(block: NonNull<Block<T>>) {
    struct Region<T>(NonNull<Block<T>>);
    impl<T> Drop for Region<T> {
        #[inline]
        fn drop(&mut self) {
            // SAFETY: the sole guard owns the original allocation and uses
            // its exact layout. Block destruction has completed or unwound.
            unsafe { Mnemosyne.dealloc(self.0.cast().as_ptr(), Layout::new::<Block<T>>()) };
        }
    }
    let _region = Region(block);
    // SAFETY: the final owner has exclusive access to the initialized block.
    unsafe { block.as_ptr().drop_in_place() };
}
