//! Tests for the single-walk bounds-checked C shim helpers (`#512`).

use crate::{EINVAL, errno, free, malloc_usable_size, realloc};
use core::ffi::c_void;

#[test]
fn checked_helpers_reject_trailing_slack_of_non_segment_multiple_mapping() {
    extern crate std;
    use mnemosyne_core::constants::SEGMENT_SIZE;
    use mnemosyne_core::types::segment::registry::{
        LEAF_BYTES, VA_BITS, mapping_donor, mapping_donor_checked, register_mapping,
        unregister_mapping,
    };
    use std::alloc::{Layout, alloc, dealloc};

    let _guard = crate::tests::SHIM_LOCK
        .lock()
        .expect("shim test lock poisoned");
    let shift = SEGMENT_SIZE.trailing_zeros();
    let base = ((1usize << (VA_BITS - shift - 2)) + 8) * SEGMENT_SIZE;
    let len = SEGMENT_SIZE + 96 * 1024;
    let leaf_layout = Layout::from_size_align(
        LEAF_BYTES,
        core::mem::align_of::<core::sync::atomic::AtomicPtr<u8>>(),
    )
    .expect("leaf layout must be valid");
    let mapping = core::ptr::without_provenance_mut::<u8>(base);

    // SAFETY: fabricated address is never dereferenced (the test checks only
    // ownership rejection on the trailing slack); leaves come from the global
    // allocator with `LEAF_BYTES` size and `AtomicPtr<u8>` alignment.
    unsafe {
        register_mapping(
            mapping,
            len,
            || alloc(leaf_layout),
            |leaf| dealloc(leaf, leaf_layout),
        )
    }
    .expect("fabricated mapping registration must succeed");

    let trailing = core::ptr::without_provenance_mut::<c_void>(base + len);
    assert!(!mapping_donor(trailing.addr()).is_null());
    assert!(mapping_donor_checked(trailing.addr()).is_null());
    assert!(errno::checked_owned_donor(trailing).is_null());
    // SAFETY: `trailing` is rejected by `checked_owned_donor` /
    // `try_usable_size_checked`, so none of these calls dereference it.
    unsafe {
        assert!(mnemosyne_local::try_usable_size_checked(trailing.cast::<u8>()).is_none());
        assert_eq!(malloc_usable_size(trailing), 0);
        errno::set_errno(0);
        assert!(realloc(trailing, 64).is_null());
        assert_eq!(errno::get_errno(), EINVAL);
        free(trailing);
    }

    // SAFETY: `mapping`/`len` were registered above with no concurrent frees.
    unsafe { unregister_mapping(mapping, len) };
}
