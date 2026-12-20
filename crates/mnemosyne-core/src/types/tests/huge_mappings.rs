//! The suffix a huge allocation reports, at an ordinary base and at the
//! top of the address space.

use crate::quantity::HugeMappingBytes;
use crate::types::Segment;
use themis::NumaNodeId;

#[test]
fn huge_mapping_suffix_uses_raw_mapping_base() {
    let mut segment_storage = core::mem::MaybeUninit::<Segment>::uninit();
    let segment = segment_storage.as_mut_ptr();
    let mut mapping = std::vec![0_u8; 0x4000];
    let raw = mapping.as_mut_ptr();
    unsafe {
        Segment::initialize(segment, raw, NumaNodeId::ZERO);
        (*segment).huge_mapping_bytes = HugeMappingBytes::new(0x4000);
    }

    let expected_key =
        (segment as usize).wrapping_add(crate::constants::ALLOC_PAGE_BYTES) ^ (usize::MAX / 3);
    assert_eq!(
        unsafe { (*segment).keys[1] },
        expected_key,
        "segment page keys must use the pointer-width mask"
    );

    let user_ptr = unsafe { raw.add(0x1800) }.cast_const();
    let suffix = unsafe { (*segment).huge_mapping_suffix_from(user_ptr) };

    assert_eq!(
        suffix, 0x2800,
        "huge usable suffix must be raw_alloc_ptr + block_size - user_ptr"
    );
}
#[test]
fn huge_mapping_suffix_is_address_space_safe() {
    let mut segment_storage = core::mem::MaybeUninit::<Segment>::uninit();
    let segment = segment_storage.as_mut_ptr();
    // The case is about arithmetic at the top of the address space, so the two
    // pointers are synthesized at their addresses rather than offset from one
    // another: `add` on a pointer with no allocation behind it is UB in its own
    // right, which is what Miri reported here, and it is not the property under
    // test. `huge_mapping_suffix_from` only reads `.addr()`, so neither pointer
    // is ever dereferenced.
    let base = usize::MAX - 0x4000;
    let raw = core::ptr::without_provenance_mut::<u8>(base);
    unsafe {
        Segment::initialize(segment, raw, NumaNodeId::ZERO);
        (*segment).huge_mapping_bytes = HugeMappingBytes::new(0x4000);
    }

    let user_ptr = core::ptr::without_provenance::<u8>(base + 0x1800);
    let suffix = unsafe { (*segment).huge_mapping_suffix_from(user_ptr) };

    assert_eq!(
        suffix, 0x2800,
        "huge suffix must avoid wrapping near the top of the address space"
    );
}

#[cfg(target_pointer_width = "64")]
#[test]
fn huge_mapping_suffix_preserves_lengths_at_and_above_4gib() {
    use crate::constants::{ALLOC_PAGE_BYTES, SEGMENT_ALIGN};
    use crate::quantity::RequestedBytes;

    let exact_mult = (8usize << 30) - SEGMENT_ALIGN - ALLOC_PAGE_BYTES;
    for size in [4usize << 30, exact_mult] {
        let total = size + SEGMENT_ALIGN + ALLOC_PAGE_BYTES;
        if size == exact_mult {
            assert_eq!(total % (1usize << 32), 0);
        }
        let mut segment_storage = core::mem::MaybeUninit::<Segment>::uninit();
        let segment = segment_storage.as_mut_ptr();
        let base = 0x0000_2000_0000_0000usize;
        let raw = core::ptr::without_provenance_mut::<u8>(base);
        // SAFETY: `segment` points to valid `MaybeUninit<Segment>` storage;
        // `huge_mapping_suffix_from` only inspects `.addr()` on `raw`/`user_ptr`.
        unsafe {
            Segment::initialize(segment, raw, NumaNodeId::ZERO);
            (*segment).huge_mapping_bytes = HugeMappingBytes::new(total);
            (*segment).requested_bytes = RequestedBytes::new(size);
            let user_ptr = core::ptr::without_provenance::<u8>(base + ALLOC_PAGE_BYTES);
            assert_eq!((*segment).huge_mapping_bytes.get(), total);
            assert_eq!((*segment).requested_bytes.get(), size);
            assert!((*segment).pages[0].block_size.is_zero());
            assert_eq!((*segment).pages[0].alloc_count, 0);
            assert!((*segment).huge_mapping_suffix_from(user_ptr) >= size);
        }
    }
}
