//! Checked access for copy-on-write storage.
use super::{Shared, count};

impl<T> Shared<T> {
    /// Whether this handle was the sole owner at the observation.
    ///
    /// This snapshot grants no access rights. Use [Self::get_mut] to
    /// exclude new clones throughout an exclusive borrow.
    #[inline]
    #[must_use]
    pub fn is_unique(owner: &Self) -> bool {
        // SAFETY: the borrowed owner keeps this count live.
        count::unique(unsafe { &(*owner.block()).strong })
    }

    /// Borrow the payload exclusively if no other owner exists.
    ///
    /// A competing owner may cause a conservative rejection. The caller
    /// can retry after synchronization or detach its storage. Requiring
    /// [core::panic::UnwindSafe] prevents extracting a panic-sensitive
    /// payload by replacement through a handle moved into catch_unwind.
    ///
    /// ```compile_fail
    /// use mnemosyne::Shared;
    /// let mut number = 7;
    /// let mut owner = Shared::new(&mut number);
    /// let _ = Shared::get_mut(&mut owner);
    /// ```
    #[inline]
    pub fn get_mut(owner: &mut Self) -> Option<&mut T>
    where
        T: core::panic::UnwindSafe,
    {
        if !Self::is_unique(owner) {
            return None;
        }
        // SAFETY: the acquire observation synchronizes with all prior
        // releases. No weak handles can upgrade. Creating a second owner
        // requires borrowing this sole handle, excluded for the lifetime
        // of the returned reference. The counter is a disjoint field.
        Some(unsafe { &mut (*owner.block()).value })
    }
}
