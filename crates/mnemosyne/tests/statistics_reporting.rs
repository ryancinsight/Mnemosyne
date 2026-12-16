use core::alloc::{GlobalAlloc, Layout};
use mnemosyne::{
    AllocPolicy, HardenedPolicy, MemoryBackendWrapper, MemoryStats, MnemosyneAllocator,
    SecurePolicy, StandardPolicy, memory_stats_json, memory_stats_json_generic,
};

#[test]
fn json_reads_the_selected_policy_slot_and_serializes_stored_backend_counters() {
    let hardened = MnemosyneAllocator::<HardenedPolicy>::new();
    let secure = MnemosyneAllocator::<SecurePolicy>::new();
    let layout = Layout::from_size_align(64, 8).expect("valid fixture layout");
    // SAFETY: The layout is valid and non-zero. Each successful block is
    // released once through its original allocator with the same layout.
    let (standard_json, hardened_json, secure_json) = unsafe {
        let hardened_ptr = hardened.alloc(layout);
        assert!(!hardened_ptr.is_null());
        let standard_json = memory_stats_json();
        let hardened_json = memory_stats_json_generic::<HardenedPolicy, MemoryBackendWrapper>();
        hardened.dealloc(hardened_ptr, layout);

        let secure_ptrs = [secure.alloc(layout), secure.alloc(layout)];
        assert!(secure_ptrs.iter().all(|ptr| !ptr.is_null()));
        let secure_json = memory_stats_json_generic::<SecurePolicy, MemoryBackendWrapper>();
        for ptr in secure_ptrs {
            secure.dealloc(ptr, layout);
        }
        (standard_json, hardened_json, secure_json)
    };

    for (json, policy, flags, fingerprint, live) in [
        (
            standard_json,
            "standard",
            StandardPolicy::MITIGATION_FLAGS,
            StandardPolicy::POLICY_FINGERPRINT,
            0,
        ),
        (
            secure_json,
            "secure",
            SecurePolicy::MITIGATION_FLAGS,
            SecurePolicy::POLICY_FINGERPRINT,
            2,
        ),
        (
            hardened_json,
            "hardened",
            HardenedPolicy::MITIGATION_FLAGS,
            HardenedPolicy::POLICY_FINGERPRINT,
            1,
        ),
    ] {
        assert!(json.contains(&format!("\"policy_name\":\"{policy}\"")));
        assert!(json.contains(&format!("\"mitigation_flags\":{flags},")));
        assert!(json.ends_with(&format!("\"policy_fingerprint\":{fingerprint}}}")));
        assert!(
            json.contains(&format!("\"current_thread_live_allocations\":{live},")),
            "{policy} live count"
        );
    }

    let snapshot = MemoryStats {
        decommit_bytes: 12_345,
        guard_install_calls: 7,
        guard_install_bytes: 98_765,
        ..MemoryStats::default()
    };
    let json = snapshot.to_json_with_bins(&[]);
    assert!(json.contains("\"decommit_bytes\":12345,"));
    assert!(json.contains("\"guard_install_calls\":7,"));
    assert!(json.contains("\"guard_install_bytes\":98765,"));
    assert!(json.contains("\"size_class_occupancy\":[{"));
}
