//! Core `AlignedVec` allocation, growth, mutation, and trait tests.

extern crate std;
use super::super::aligned_vec::AlignedVec;
use super::super::element::DEFAULT_SCRATCH_ALIGN;
use super::super::pool::ScratchPool;

#[test]
fn aligned_vec_capacity_and_alignment() {
    let mut v = AlignedVec::<f64>::with_capacity(256);
    v.ensure_len(256);
    assert_eq!(v.len(), 256);
    assert!(v.capacity() >= 256);
    assert_eq!(v.as_mut_ptr() as usize % DEFAULT_SCRATCH_ALIGN, 0);
}

#[test]
fn aligned_vec_growth_preserves_data() {
    let mut v = AlignedVec::<f32>::with_capacity(4);
    v.ensure_len(4);
    v.as_mut_slice().copy_from_slice(&[1.0, 2.0, 3.0, 4.0]);
    v.ensure_len(8);
    assert_eq!(&v.as_slice()[..4], &[1.0, 2.0, 3.0, 4.0]);
    assert_eq!(v.len(), 8);
}

#[test]
fn aligned_vec_zero_capacity_is_valid() {
    let v = AlignedVec::<f32>::dangling();
    assert_eq!(v.len(), 0);
    assert!(v.is_empty());
    assert_eq!(v.capacity(), 0);
    assert_eq!(v.as_ptr().addr() % DEFAULT_SCRATCH_ALIGN, 0);
    ScratchPool::<f32>::new().with_scratch(0, |slice| {
        assert!(slice.is_empty());
        assert_eq!(slice.as_ptr().addr() % DEFAULT_SCRATCH_ALIGN, 0);
    });
}

#[test]
fn aligned_vec_into_vec() {
    let mut v = AlignedVec::<f64>::with_capacity(4);
    v.ensure_len(4);
    let expected = [1.0, 2.0, 3.0, 4.0];
    v.as_mut_slice().copy_from_slice(&expected);
    let vec = v.into_vec();
    assert_eq!(vec.as_slice(), expected);
    assert_eq!(vec.len(), expected.len());
}

#[test]
fn aligned_vec_clear_resets_len_without_reallocating() {
    let mut v = AlignedVec::<f32>::zeroed(16);
    let ptr_before = v.as_mut_ptr();
    let cap_before = v.capacity();
    v.clear();
    assert_eq!(v.len(), 0);
    assert!(v.is_empty());
    assert_eq!(v.capacity(), cap_before);
    assert_eq!(v.as_mut_ptr(), ptr_before);
}

#[test]
fn aligned_vec_push_appends_elements() {
    let mut v = AlignedVec::<f64>::with_capacity(4);
    for i in 0..4_u64 {
        v.push(i as f64);
    }
    assert_eq!(v.len(), 4);
    assert_eq!(&v[..], &[0.0, 1.0, 2.0, 3.0]);
}

#[test]
fn aligned_vec_push_grows_when_capacity_exceeded() {
    let mut v = AlignedVec::<f32>::with_capacity(2);
    v.push(1.0);
    v.push(2.0);
    v.push(3.0); // triggers growth
    assert_eq!(v.len(), 3);
    assert!(v.capacity() >= 3);
    assert_eq!(&v[..], &[1.0_f32, 2.0, 3.0]);
}

#[test]
fn aligned_vec_extend_from_slice_appends_all() {
    let mut v = AlignedVec::<f64>::with_capacity(4);
    v.extend_from_slice(&[1.0, 2.0, 3.0]);
    v.extend_from_slice(&[4.0, 5.0]);
    assert_eq!(v.len(), 5);
    assert_eq!(&v[..], &[1.0, 2.0, 3.0, 4.0, 5.0]);
}

#[test]
fn aligned_vec_clear_then_extend_reuses_allocation() {
    let mut v = AlignedVec::<f64>::with_capacity(8);
    v.extend_from_slice(&[10.0, 20.0, 30.0]);
    let cap_after_first_fill = v.capacity();
    let ptr_after_first_fill = v.as_mut_ptr();
    v.clear();
    v.extend_from_slice(&[1.0, 2.0]);
    // Same allocation reused — no realloc when length is smaller.
    assert_eq!(v.capacity(), cap_after_first_fill);
    assert_eq!(v.as_mut_ptr(), ptr_after_first_fill);
    assert_eq!(&v[..], &[1.0, 2.0]);
}

#[test]
fn aligned_vec_truncate_shrinks_without_reallocating() {
    let mut v = AlignedVec::<f32>::zeroed(8);
    v.as_mut_slice()
        .copy_from_slice(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
    let cap_before = v.capacity();
    v.truncate(3);
    assert_eq!(v.len(), 3);
    assert_eq!(v.capacity(), cap_before);
    assert_eq!(&v[..], &[1.0_f32, 2.0, 3.0]);
}

#[test]
fn aligned_vec_extend_from_iter_appends_mapped_values() {
    let mut v = AlignedVec::<f32>::with_capacity(4);
    v.extend_from_iter((1..=4_u32).map(|x| x as f32 * 0.5));
    assert_eq!(&v[..], &[0.5, 1.0, 1.5, 2.0]);
}

#[test]
fn aligned_vec_push_grows_and_preserves_order() {
    let mut v = AlignedVec::<f32>::with_capacity(2);
    for i in 0..9 {
        v.push(i as f32);
    }
    assert_eq!(v.len(), 9);
    assert!(v.capacity() >= 9);
    assert_eq!(v.as_slice(), &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
    assert_eq!(v.as_mut_ptr() as usize % DEFAULT_SCRATCH_ALIGN, 0);
}

#[test]
fn aligned_vec_extend_from_slice_appends_after_existing() {
    let mut v = AlignedVec::<u32>::from_slice(&[1, 2, 3]);
    v.extend_from_slice(&[4, 5]);
    v.extend_from_slice(&[]);
    assert_eq!(v.as_slice(), &[1, 2, 3, 4, 5]);
}

#[test]
fn aligned_vec_from_slice_copies_the_source() {
    let source = [1.5_f64, 2.5, 3.5];
    let mut v = AlignedVec::from_slice(&source);
    v.as_mut_slice()[0] = 9.0;
    assert_eq!(source[0], 1.5);
    assert_eq!(v.as_slice(), &[9.0, 2.5, 3.5]);
}

#[test]
fn aligned_vec_filled_writes_every_element() {
    let v = AlignedVec::filled(5, 7_u8);
    assert_eq!(v.as_slice(), &[7, 7, 7, 7, 7]);
    assert_eq!(AlignedVec::filled(0, 7_u8).len(), 0);
}

#[test]
fn aligned_vec_resize_grows_with_value_and_shrinks_in_place() {
    let mut v = AlignedVec::<i32>::from_slice(&[1, 2]);
    v.resize(5, -1);
    assert_eq!(v.as_slice(), &[1, 2, -1, -1, -1]);
    let grown = v.capacity();
    v.resize(2, 0);
    assert_eq!(v.as_slice(), &[1, 2]);
    assert_eq!(v.capacity(), grown, "shrinking keeps the allocation");
    v.resize(4, 8);
    assert_eq!(v.as_slice(), &[1, 2, 8, 8]);
}

#[test]
fn aligned_vec_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AlignedVec<f64>>();
}

// -- Phase 16: New collection ops ---------------------------------------------

#[test]
fn aligned_vec_pop_returns_last_element() {
    let mut v = AlignedVec::<u32>::from_slice(&[10, 20, 30]);
    assert_eq!(v.pop(), Some(30));
    assert_eq!(v.pop(), Some(20));
    assert_eq!(v.pop(), Some(10));
    assert_eq!(v.pop(), None);
}

#[test]
fn aligned_vec_swap_remove_unordered() {
    let mut v = AlignedVec::<i32>::from_slice(&[1, 2, 3, 4, 5]);
    let r = v.swap_remove(1); // removes 2, swaps 5 in
    assert_eq!(r, 2);
    assert_eq!(v.len(), 4);
    assert!(!v.as_slice().contains(&2));
    assert!(v.as_slice().contains(&5));
}

#[test]
fn aligned_vec_remove_preserves_order() {
    let mut v = AlignedVec::<i32>::from_slice(&[10, 20, 30, 40]);
    assert_eq!(v.remove(1), 20);
    assert_eq!(v.as_slice(), &[10, 30, 40]);
}

#[test]
fn aligned_vec_insert_shifts_right() {
    let mut v = AlignedVec::<i32>::from_slice(&[1, 3]);
    v.insert(1, 2);
    assert_eq!(v.as_slice(), &[1, 2, 3]);
}

#[test]
fn aligned_vec_retain_filters_in_place() {
    let mut v = AlignedVec::<i32>::from_slice(&[1, 2, 3, 4, 5, 6]);
    v.retain(|&x| x % 2 == 0);
    assert_eq!(v.as_slice(), &[2, 4, 6]);
}

#[test]
fn aligned_vec_dedup_consecutive() {
    let mut v = AlignedVec::<i32>::from_slice(&[1, 1, 2, 3, 3, 3, 2]);
    v.dedup();
    assert_eq!(v.as_slice(), &[1, 2, 3, 2]);
}

#[test]
fn aligned_vec_sort_and_dedup() {
    let mut v = AlignedVec::<i32>::from_slice(&[3, 1, 2, 1, 3, 2]);
    v.sort_unstable();
    v.dedup();
    assert_eq!(v.as_slice(), &[1, 2, 3]);
}

#[test]
fn aligned_vec_append_drains_source() {
    let mut a = AlignedVec::<u32>::from_slice(&[1, 2, 3]);
    let mut b = AlignedVec::<u32>::from_slice(&[4, 5, 6]);
    a.append(&mut b);
    assert_eq!(a.as_slice(), &[1, 2, 3, 4, 5, 6]);
    assert!(b.is_empty());
}

#[test]
fn aligned_vec_split_off() {
    let mut v = AlignedVec::<i32>::from_slice(&[1, 2, 3, 4, 5]);
    let tail = v.split_off(2);
    assert_eq!(v.as_slice(), &[1, 2]);
    assert_eq!(tail.as_slice(), &[3, 4, 5]);
}

#[test]
fn aligned_vec_shrink_to_fit() {
    let mut v = AlignedVec::<u32>::with_capacity(256);
    v.push(1);
    v.shrink_to_fit();
    assert_eq!(v.len(), 1);
    assert!(v.capacity() < 256);
}

#[test]
fn aligned_vec_drain_yields_and_collapses() {
    let mut v = AlignedVec::<i32>::from_slice(&[10, 20, 30, 40, 50]);
    let drained: std::vec::Vec<i32> = v.drain(1, 3).collect();
    assert_eq!(drained, &[20, 30]);
    assert_eq!(v.as_slice(), &[10, 40, 50]);
}

#[test]
fn aligned_vec_from_fn() {
    let v = AlignedVec::<u32>::from_fn(5, |i| (i as u32 + 1) * 10);
    assert_eq!(v.as_slice(), &[10, 20, 30, 40, 50]);
}

#[test]
fn aligned_vec_clone_from_reuses_sufficient_capacity() {
    let source = AlignedVec::from_slice(&[10u32, 20, 30]);
    for capacity in [3, 7] {
        let mut target = AlignedVec::with_capacity(capacity);
        target.push(7);
        let ptr = target.as_ptr();
        target.clone_from(&source);
        assert_eq!(target.as_ptr(), ptr);
        assert_eq!(target.capacity(), capacity);
        assert_eq!(target.as_slice(), source.as_slice());
    }

    let mut small = AlignedVec::with_capacity(1);
    small.clone_from(&source);
    assert!(small.capacity() >= source.len());
    assert_eq!(small.as_slice(), source.as_slice());
}

#[test]
fn aligned_vec_partition_in_place_evaluates_each_element_once() {
    let mut single_false = AlignedVec::from_slice(&[2u32]);
    let mut calls = 0usize;
    let pivot = single_false.partition_in_place(|&x| {
        calls += 1;
        x % 2 == 1
    });
    assert_eq!(pivot, 0);
    assert_eq!(calls, 1);

    let mut mixed = AlignedVec::from_slice(&[1u32, 2, 3, 4, 6, 5]);
    let mut mixed_calls = 0usize;
    let pivot = mixed.partition_in_place(|&x| {
        mixed_calls += 1;
        x % 2 == 1
    });
    assert_eq!(pivot, 3);
    assert_eq!(mixed_calls, mixed.len());
    assert!(mixed.as_slice()[..pivot].iter().all(|x| x % 2 == 1));
    assert!(mixed.as_slice()[pivot..].iter().all(|x| x % 2 == 0));
}

#[test]
fn aligned_vec_resize_with_panic_preserves_the_initialized_prefix() {
    let mut target = AlignedVec::from_slice(&[7u32]);
    let mut calls = 0;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        target.resize_with(4, || {
            calls += 1;
            assert!(calls < 2, "stop after writing one element");
            99
        });
    }));
    assert!(result.is_err());
    assert_eq!(calls, 2);
    assert_eq!(target.as_slice(), &[7]);
    target.ensure_len(4);
    assert_eq!(target.as_slice(), &[7, 0, 0, 0]);
}

#[test]
fn aligned_vec_from_iterator() {
    let v: AlignedVec<u32> = (0u32..5).collect();
    assert_eq!(v.as_slice(), &[0, 1, 2, 3, 4]);
}

#[test]
fn aligned_vec_extend_and_extend_by_ref() {
    let mut v = AlignedVec::<u32>::from_slice(&[0, 1, 2]);
    v.extend(3u32..6);
    assert_eq!(v.as_slice(), &[0, 1, 2, 3, 4, 5]);
    let extra = [10u32, 20];
    v.extend(extra.iter());
    assert_eq!(&v.as_slice()[6..], &[10, 20]);
}

#[test]
fn aligned_vec_double_ended_iter() {
    let v = AlignedVec::<i32>::from_slice(&[1, 2, 3, 4]);
    let rev: std::vec::Vec<i32> = v.into_iter().rev().collect();
    assert_eq!(rev, &[4, 3, 2, 1]);
}

#[test]
fn aligned_vec_as_ref_and_borrow() {
    let v = AlignedVec::<u8>::from_slice(&[1, 2, 3]);
    let r: &[u8] = v.as_ref();
    assert_eq!(r, &[1, 2, 3]);
    use core::borrow::Borrow;
    let b: &[u8] = v.borrow();
    assert_eq!(b, &[1, 2, 3]);
}

#[test]
fn aligned_vec_spare_capacity_and_set_len() {
    let mut v = AlignedVec::<u32>::with_capacity(8);
    v.push(0);
    let spare = v.spare_capacity_mut();
    unsafe {
        let slice = &mut *spare;
        slice[0] = 1;
        slice[1] = 2;
        v.set_len_unchecked(3);
    }
    assert_eq!(v.as_slice(), &[0, 1, 2]);
}

/// #393: a zero-sized element never overflows its layout, so `reserve` must
/// itself reject `len + additional > usize::MAX` instead of saturating and
/// letting the following write wrap `len`.
#[cfg(feature = "bytemuck")]
#[test]
#[should_panic(expected = "AlignedVec: capacity overflow")]
fn aligned_vec_zst_push_past_usize_max_panics() {
    let mut v = AlignedVec::<()>::with_capacity(usize::MAX);
    // SAFETY: `capacity == usize::MAX` and `()` has no bytes to initialize.
    unsafe { v.set_len_unchecked(usize::MAX) };
    v.push(());
}

#[cfg(feature = "bytemuck")]
#[test]
#[should_panic(expected = "AlignedVec: capacity overflow")]
fn aligned_vec_zst_extend_past_usize_max_panics() {
    let mut v = AlignedVec::<()>::with_capacity(usize::MAX);
    // SAFETY: as above.
    unsafe { v.set_len_unchecked(usize::MAX - 1) };
    v.extend_from_slice(&[(), ()]);
}
