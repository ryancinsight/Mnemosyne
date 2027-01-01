//! The count makes the block nonempty even for a zero-sized payload.
use super::{Block, Shared, atomic::AtomicUsize};
use crate::Region;
use core::ptr::NonNull;

impl<T> Shared<T> {
    #[inline]
    pub(super) fn block(&self) -> *mut Block<T> {
        Region::<Block<T>>::start(self.base)
    }
}

#[inline]
pub(super) fn allocate<T>(value: T) -> NonNull<u8> {
    let region = Region::<Block<T>>::new(1);
    let ptr = region.as_ptr();
    // SAFETY: the fresh region exclusively holds one aligned block.
    // Initialize fields in place without materializing a padded block
    // temporary on the caller's stack.
    unsafe {
        (&raw mut (*ptr).strong).write(AtomicUsize::new(1));
        (&raw mut (*ptr).value).write(value);
    }
    region.into_base()
}

/// # Safety
/// The caller must own the unique final release of this live block.
#[inline]
pub(super) unsafe fn destroy<T>(base: NonNull<u8>) {
    // SAFETY: allocate transferred one matching block to the strong owners.
    // The final owner restores the region guard before running user drop.
    let region = unsafe { Region::<Block<T>>::from_base(base, 1) };
    // SAFETY: the last owner has exclusive access to the initialized block.
    unsafe { region.as_ptr().drop_in_place() };
}
