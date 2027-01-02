//! Deallocation routing: entry points, the classified fast path, the
//! cold page/segment transitions, and the allocator-in-hand helpers.

mod classified;
mod cold;
mod entry;
mod internal;

pub use classified::thread_free_with_donor;
pub use entry::{thread_free, thread_free_layout, thread_free_sized, thread_free_typed};
pub(crate) use internal::do_local_free_for_segment;
pub use internal::{do_local_free_internal, do_local_free_internal_policy};
