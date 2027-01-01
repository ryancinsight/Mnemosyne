//! A strong owner for stable Rust consumers with an independent global allocator.
//! A process-allocated Arc around a provider allocation would need two regions.
//! Keep the count and value together, using the same layout on every thread.
//! No weak observers or mutable projections can outlive the final strong release.
use core::{marker::PhantomData, ptr::NonNull, sync::atomic};

mod count;
mod lifetime;
mod storage;

struct Block<T> {
    strong: atomic::AtomicUsize,
    value: T,
}

/// Shared ownership of a value and its strong count in one Mnemosyne allocation.
///
/// A successful clone never allocates. Cloning at `usize::MAX` owners panics
/// before modifying the count. The final owner destroys the payload and returns
/// the region to Mnemosyne, even if the destructor unwinds. Strong cycles leak.
/// Sharing between threads requires both `Send` and `Sync` on the payload.
///
/// ```
/// use mnemosyne::Shared;
/// use std::{cell::UnsafeCell, sync::atomic::AtomicPtr};
/// // Shared ownership only exposes a borrow, even when a pointer guards
/// // interior mutable slots. Moving the handle across unwind is safe.
/// fn require_unwind<T: std::panic::UnwindSafe>() {}
/// require_unwind::<Shared<AtomicPtr<UnsafeCell<usize>>>>();
/// let owner = Shared::new([17, 29]);
/// let reader = owner.clone();
/// assert!(std::ptr::eq(&*owner, &*reader));
/// ```
///
/// ```compile_fail
/// use mnemosyne::Shared;
/// let local = Shared::new(std::cell::Cell::new(1));
/// std::thread::spawn(move || local.set(2));
/// ```
#[repr(transparent)]
pub struct Shared<T> {
    block: NonNull<Block<T>>,
    owns: PhantomData<Block<T>>,
}

impl<T> Shared<T> {
    /// Move a value into one allocation, including for zero-sized payloads.
    /// Allocation failure invokes the standard allocation error handler.
    #[inline]
    pub fn new(value: T) -> Self {
        Self {
            block: storage::allocate(value),
            owns: PhantomData,
        }
    }
}
