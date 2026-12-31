use super::state::NUM_CPU_SLOTS;
use super::types::PerCpuCacheHandle;

#[test]
fn cache_handle_allocates_storage_on_first_access() {
    let handle = PerCpuCacheHandle::new();
    assert_eq!(handle.storage.get().map(|cache| cache.slots.len()), None);

    let _cache = handle.get();

    assert_eq!(
        handle.storage.get().map(|cache| cache.slots.len()),
        Some(NUM_CPU_SLOTS)
    );
}

#[test]
fn out_of_range_class_is_rejected_safely() {
    let oob = mnemosyne_core::constants::NUM_SIZE_CLASSES;
    assert!(super::ops::try_alloc_cpu::<mnemosyne_core::StandardPolicy>(oob).is_null());
    let mut byte = 0u8;
    assert!(!super::ops::try_free_cpu(&raw mut byte, oob, false));
}
