//! `AlignedVec` shrink, slice, search, sort, UTF-8, macro, and size-class tests.

extern crate std;
use super::super::aligned_vec::AlignedVec;

#[test]
fn aligned_vec_shrink_reduces_capacity_and_clamps_len() {
    let mut v = AlignedVec::<f64>::with_capacity(256);
    v.ensure_len(256);
    v.truncate(16);
    v.shrink_to(32);
    assert_eq!(v.capacity(), 32);
    assert_eq!(v.len(), 16, "initialized prefix survives a shrink");
    // Growth past the shrunk capacity works and re-zeros the new range.
    v.ensure_len(64);
    assert_eq!(v.len(), 64);
    assert!(
        v.as_slice()[16..].iter().all(|&x| x == 0.0),
        "newly grown range is zeroed"
    );
}

#[test]
fn aligned_vec_shrink_to_zero_frees_and_never_over_shrinks() {
    let mut v = AlignedVec::<f64>::zeroed(128);
    v.shrink_to(0);
    assert_eq!((v.capacity(), v.len()), (0, 0));
    v.shrink_to(0);
    assert_eq!(v.capacity(), 0, "shrinking an empty buffer is a no-op");
    let mut grown = AlignedVec::<u8>::zeroed(64);
    grown.shrink_to(128);
    assert_eq!(
        grown.capacity(),
        64,
        "shrinking to a larger size is a no-op"
    );
}

/// The retention fix must not trade memory savings for excessive reallocation
/// and copy traffic on the warm-up path.
#[test]
fn aligned_vec_growth_stays_geometric() {
    const TARGET_LEN: usize = 1 << 16;
    let mut v = AlignedVec::<f64>::dangling();
    let mut previous_capacity = 0;
    let mut growth_events = 0;
    for len in 1..=TARGET_LEN {
        v.ensure_len(len);
        let capacity = v.capacity();
        if capacity != previous_capacity {
            if previous_capacity != 0 {
                assert!(
                    capacity >= previous_capacity * 2,
                    "growth must at least double capacity: {previous_capacity} -> {capacity}"
                );
            }
            growth_events += 1;
            previous_capacity = capacity;
        }
    }
    assert!(
        growth_events <= 17,
        "2^16 extensions should need at most 17 geometric allocations, got {growth_events}"
    );
}

#[test]
fn aligned_vec_resize_with_grows_using_closure() {
    let mut v = AlignedVec::<u32>::from_slice(&[1, 2]);
    let mut counter = 10u32;
    v.resize_with(5, || {
        counter += 1;
        counter
    });
    assert_eq!(v.len(), 5);
    assert_eq!(&v.as_slice()[..2], &[1, 2]);
    // Elements 2..5 produced by closure
    assert!(v.as_slice()[2] > 10);
    assert!(v.as_slice()[4] > v.as_slice()[2]);
}

#[test]
fn aligned_vec_resize_with_shrinks_like_truncate() {
    let mut v = AlignedVec::<i32>::from_slice(&[1, 2, 3, 4, 5]);
    v.resize_with(3, || 99);
    assert_eq!(v.as_slice(), &[1, 2, 3]);
}

#[test]
fn aligned_vec_fill_with_overwrites_all_elements() {
    let mut v = AlignedVec::<u32>::from_slice(&[0, 0, 0, 0]);
    let mut idx = 0u32;
    v.fill_with(|| {
        idx += 1;
        idx
    });
    assert_eq!(v.as_slice(), &[1, 2, 3, 4]);
}
// ---- Phase 18b: concat / binary_search / contains / position ---------------

#[test]
fn aligned_vec_concat_merges_two_slices() {
    let v = AlignedVec::<u32>::concat(&[1, 2, 3], &[4, 5, 6]);
    assert_eq!(v.as_slice(), &[1, 2, 3, 4, 5, 6]);
}

#[test]
fn aligned_vec_concat_with_empty() {
    let v = AlignedVec::<u8>::concat(&[10, 20], &[]);
    assert_eq!(v.as_slice(), &[10, 20]);
    let v2 = AlignedVec::<u8>::concat(&[], &[30, 40]);
    assert_eq!(v2.as_slice(), &[30, 40]);
}

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_binary_search_finds_element() {
    let v = AlignedVec::<i32>::from_slice(&[1, 3, 5, 7, 9]);
    assert_eq!(v.binary_search(&5), Ok(2));
    assert!(v.binary_search(&4).is_err());
}

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_contains_and_position() {
    let v = AlignedVec::<u32>::from_slice(&[10, 20, 30, 20]);
    assert!(v.contains(&20));
    assert!(!v.contains(&99));
    assert_eq!(v.position(&20), Some(1));
    assert_eq!(v.position(&99), None);
}

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_sort_unstable_inplace() {
    let mut v = AlignedVec::<i32>::from_slice(&[3, 1, 4, 1, 5, 9, 2, 6]);
    v.sort_unstable_inplace();
    assert_eq!(v.as_slice(), &[1, 1, 2, 3, 4, 5, 6, 9]);
}
// ---- Phase 20: zero_fill / copy_from_slice / as_ptr_range -----------------

#[test]
fn aligned_vec_zero_fill_resets_all_elements() {
    let mut v = AlignedVec::<u32>::from_slice(&[1, 2, 3, 4]);
    v.zero_fill();
    assert_eq!(v.as_slice(), &[0, 0, 0, 0]);
}

#[test]
fn aligned_vec_zero_fill_empty_is_noop() {
    let mut v = AlignedVec::<u8>::dangling();
    v.zero_fill(); // must not panic
    assert!(v.is_empty());
}

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_copy_from_slice() {
    let mut v = AlignedVec::<i32>::zeroed(4);
    v.copy_from_slice(&[10, 20, 30, 40]);
    assert_eq!(v.as_slice(), &[10, 20, 30, 40]);
}

#[test]
fn aligned_vec_as_ptr_range() {
    let v = AlignedVec::<u32>::from_slice(&[1, 2, 3]);
    let range = v.as_ptr_range();
    assert_eq!(
        range.end as usize - range.start as usize,
        3 * core::mem::size_of::<u32>()
    );
    assert_eq!(range.start, v.as_ptr());
}

#[test]
fn aligned_vec_as_mut_ptr_range() {
    let mut v = AlignedVec::<u32>::from_slice(&[1, 2, 3]);
    let range = v.as_mut_ptr_range();
    assert_eq!(
        range.end as usize - range.start as usize,
        3 * core::mem::size_of::<u32>()
    );
}
// ---- Phase 20b: partition_in_place ----------------------------------------

#[test]
fn aligned_vec_partition_evens_before_odds() {
    let mut v = AlignedVec::<i32>::from_slice(&[1, 2, 3, 4, 5, 6]);
    let pivot = v.partition_in_place(|&x| x % 2 == 0);
    assert_eq!(pivot, 3, "three even numbers");
    for &x in &v.as_slice()[..pivot] {
        assert_eq!(x % 2, 0, "all true-predicate elements before pivot");
    }
    for &x in &v.as_slice()[pivot..] {
        assert_eq!(x % 2, 1, "all false-predicate elements after pivot");
    }
}

#[test]
fn aligned_vec_partition_all_true() {
    let mut v = AlignedVec::<u32>::from_slice(&[2, 4, 6]);
    let pivot = v.partition_in_place(|&x| x % 2 == 0);
    assert_eq!(pivot, 3);
}

#[test]
fn aligned_vec_partition_all_false() {
    let mut v = AlignedVec::<u32>::from_slice(&[1, 3, 5]);
    let pivot = v.partition_in_place(|&x| x % 2 == 0);
    assert_eq!(pivot, 0);
}
// ---- Phase 22: Write + starts_with/ends_with + strip_prefix/suffix ---------

#[test]
fn aligned_vec_write_sink_fmt() {
    use core::fmt::Write as _;
    let mut buf = AlignedVec::<u8>::with_capacity(64);
    write!(buf, "hello {}", 42).expect("invariant: AlignedVec's Write sink never fails");
    assert_eq!(buf.as_slice(), b"hello 42");
}

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_starts_with_ends_with() {
    let v = AlignedVec::<u8>::from_slice(b"hello world");
    assert!(v.starts_with(b"hello"));
    assert!(v.ends_with(b"world"));
    assert!(!v.starts_with(b"world"));
    assert!(!v.ends_with(b"hello"));
}

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_strip_prefix_suffix() {
    let v = AlignedVec::<u8>::from_slice(b"foobar");
    assert_eq!(v.strip_prefix(b"foo"), Some(b"bar".as_ref()));
    assert_eq!(v.strip_suffix(b"bar"), Some(b"foo".as_ref()));
    assert_eq!(v.strip_prefix(b"baz"), None);
}
// ---- Phase 23: sort_unstable_by + alloc_distribution + is_sorted -----------

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_sort_unstable_by_reverse() {
    let mut v = AlignedVec::<i32>::from_slice(&[3, 1, 4, 1, 5]);
    v.sort_unstable_by(|a, b| b.cmp(a));
    // Reverse order
    assert_eq!(&v.as_slice()[0], &5);
}

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_sort_unstable_by_key() {
    let mut v = AlignedVec::<i32>::from_slice(&[-3, 1, -4, 1, 5]);
    v.sort_unstable_by_key(|x| x.unsigned_abs());
    assert_eq!(v.as_slice()[0], 1); // smallest absolute value
}

#[test]
#[expect(
    deprecated,
    reason = "covers the inherent slice duplicates until Mnemosyne 0.19.0 removes them"
)]
fn aligned_vec_is_sorted() {
    let asc = AlignedVec::<i32>::from_slice(&[1, 2, 3, 4]);
    assert!(asc.is_sorted());
    let unsorted = AlignedVec::<i32>::from_slice(&[1, 3, 2]);
    assert!(!unsorted.is_sorted());
}
// ---- Phase 24: AlignedVec<u8> string utilities ----------------------------

#[test]
fn aligned_vec_u8_from_str() {
    let v = AlignedVec::<u8>::from("hello");
    assert_eq!(v.as_slice(), b"hello");
}

#[test]
fn aligned_vec_u8_as_str_roundtrip() {
    let mut v = AlignedVec::<u8>::from("rust");
    assert_eq!(
        v.as_str().expect("invariant: pushed bytes are ASCII"),
        "rust"
    );
    v.push(b'!');
    assert_eq!(
        v.as_str().expect("invariant: pushed bytes are ASCII"),
        "rust!"
    );
}

#[test]
fn aligned_vec_u8_display_utf8() {
    let v = AlignedVec::<u8>::from("display");
    let s = std::format!("{v}");
    assert_eq!(s, "display");
}
// ---- Phase 26: aligned_vec! macro ----------------------------------------

#[test]
fn aligned_vec_macro_from_literals() {
    let v = crate::aligned_vec![1u32, 2, 3];
    assert_eq!(v.as_slice(), &[1, 2, 3]);
}

#[test]
fn aligned_vec_macro_fill() {
    let v = crate::aligned_vec![42u8; 5];
    assert_eq!(v.len(), 5);
    assert!(v.iter().all(|&b| b == 42));
}

#[test]
fn aligned_vec_macro_empty() {
    let v: AlignedVec<u32> = crate::aligned_vec![];
    assert!(v.is_empty());
}
// ---- Phase 27: SizeClassInfo + ScratchPool::preload -----------------------

#[test]
fn size_class_info_for_class_round_trips() {
    use mnemosyne_core::constants::NUM_SIZE_CLASSES;
    use mnemosyne_core::size_class::{SizeClassInfo, class_to_max_blocks, class_to_size};
    for class in 0..NUM_SIZE_CLASSES {
        let info = SizeClassInfo::for_class(class).expect("in range");
        assert_eq!(info.block_size, class_to_size(class));
        assert_eq!(info.max_blocks, class_to_max_blocks(class));
        assert_eq!(info.class, class);
    }
    assert!(SizeClassInfo::for_class(NUM_SIZE_CLASSES).is_none());
}

#[test]
fn size_class_info_block_index_matches() {
    use mnemosyne_core::size_class::{SizeClassInfo, block_index_in_page};
    let info = SizeClassInfo::for_class(0).expect("invariant: class 0 is the 16-byte class");
    for offset in (0..mnemosyne_core::constants::ALLOC_PAGE_BYTES).step_by(16) {
        assert_eq!(info.block_index(offset), block_index_in_page(0, offset));
    }
}
