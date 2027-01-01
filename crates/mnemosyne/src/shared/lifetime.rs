//! The only access granted by a handle is a shared borrow of the payload.
use super::{Shared, count, storage};
use core::ops::Deref;

// SAFETY: shared reads require Sync and final drop may transfer T to a
// different thread. Mnemosyne supports release from any thread.
unsafe impl<T: Send + Sync> Send for Shared<T> {}
// SAFETY: concurrent borrows expose only &T. A clone can become the final
// owner on the borrowing thread, hence the additional Send requirement.
unsafe impl<T: Send + Sync> Sync for Shared<T> {}

impl<T> Deref for Shared<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        // SAFETY: this borrow keeps at least one strong owner live.
        unsafe { &self.block.as_ref().value }
    }
}
impl<T> Clone for Shared<T> {
    #[inline]
    fn clone(&self) -> Self {
        // SAFETY: self retains the block until the new count is acquired.
        count::retain(unsafe { &self.block.as_ref().strong });
        Self {
            block: self.block,
            owns: self.owns,
        }
    }
}
impl<T> Drop for Shared<T> {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: this handle still owns one strong count on entry.
        if count::release(unsafe { &self.block.as_ref().strong }) {
            // SAFETY: the last release is unique and observes prior owners.
            unsafe { storage::destroy(self.block) };
        }
    }
}

// Moving a handle through catch_unwind leaves other owners with the same
// shared-only access as &T. Nothing grants exclusive access to the payload.
impl<T: core::panic::RefUnwindSafe> core::panic::UnwindSafe for Shared<T> {}
