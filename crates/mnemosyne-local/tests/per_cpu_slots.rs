//! Isolated binary. Tests use distinct size classes in the global cache.
use core::sync::atomic::Ordering::Relaxed;
use mnemosyne_local::per_cpu::{PER_CPU_CACHE, get_current_cpu_id, try_free_cpu};

#[test]
fn first_empty_entry_for_each_occupancy_pattern() {
    // Native builds drive every mask through the full public API. Miri
    // checks every mask on the same insertion routine in the unit suite.
    // Avoid retagging the 832 KiB table for every call under the interpreter
    // while still routing each possible first-hole position through the API.
    let mut markers = [0_u8; 9];
    let ptr = markers.as_mut_ptr();
    let entries = &PER_CPU_CACHE.slots[get_current_cpu_id()].blocks[0];
    assert_eq!(entries.len(), 8);
    for occupied in 0_u8..u8::MAX {
        if cfg!(miri) && (occupied & (occupied + 1)) != 0 {
            continue;
        }
        for (i, entry) in entries.iter().enumerate() {
            let value = if occupied & (1 << i) == 0 {
                core::ptr::null_mut()
            } else {
                ptr.wrapping_add(i + 1)
            };
            entry.store(value, Relaxed);
        }
        assert!(try_free_cpu(ptr, 0, false));
        for (i, entry) in entries.iter().enumerate() {
            let expected = if i == occupied.trailing_ones() as usize {
                ptr
            } else if occupied & (1 << i) != 0 {
                ptr.wrapping_add(i + 1)
            } else {
                core::ptr::null_mut()
            };
            assert_eq!(entry.load(Relaxed), expected);
        }
    }

    // A full slot triggers a CPU refresh. Fill every CPU to cover migration.
    for slot in &PER_CPU_CACHE.slots {
        for entry in &slot.blocks[0] {
            entry.store(ptr.wrapping_add(1), Relaxed);
        }
    }
    assert!(!try_free_cpu(ptr, 0, false));
    for slot in &PER_CPU_CACHE.slots {
        for entry in &slot.blocks[0] {
            assert_eq!(
                entry.swap(core::ptr::null_mut(), Relaxed),
                ptr.wrapping_add(1)
            );
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "requires subprocess abort observation")]
fn duplicate_after_an_empty_entry_is_fatal() {
    const CHILD: &str = "MNEMOSYNE_TEST_DUPLICATE_AFTER_HOLE";
    if std::env::var_os(CHILD).is_some() {
        let mut marker = 0_u8;
        let ptr = &raw mut marker;
        let row = &PER_CPU_CACHE.slots[get_current_cpu_id()].blocks[1];
        row[7].store(ptr, Relaxed);
        let _ = try_free_cpu(ptr, 1, false);
        return;
    }
    let result = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", "duplicate_after_an_empty_entry_is_fatal"])
        .env(CHILD, "1")
        .output()
        .expect("launch duplicate-free probe");
    assert!(!result.status.success());
}
