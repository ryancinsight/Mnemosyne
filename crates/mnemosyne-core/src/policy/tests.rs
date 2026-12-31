use super::*;

#[test]
fn standard_policy_has_no_mitigations() {
    assert_eq!(StandardPolicy::MITIGATION_FLAGS, mitigations::NONE);
    assert_eq!(StandardPolicy::POLICY_NAME, "standard");
    assert_eq!(StandardPolicy::POLICY_FINGERPRINT & 0x1F, 0);
}

#[test]
fn hardened_policy_has_all_implemented_mitigations() {
    assert_eq!(HardenedPolicy::POLICY_NAME, "hardened");
    assert_ne!(HardenedPolicy::MITIGATION_FLAGS, mitigations::NONE);
    const _: () = assert!(HardenedPolicy::ENABLE_POISONING);
    const _: () = assert!(HardenedPolicy::ENABLE_FREE_LIST_ENCRYPTION);
}

#[test]
fn policy_fingerprints_are_distinct() {
    assert_ne!(
        StandardPolicy::POLICY_FINGERPRINT,
        SecurePolicy::POLICY_FINGERPRINT
    );
    assert_ne!(
        StandardPolicy::POLICY_FINGERPRINT,
        HardenedPolicy::POLICY_FINGERPRINT
    );
    assert_ne!(
        SecurePolicy::POLICY_FINGERPRINT,
        HardenedPolicy::POLICY_FINGERPRINT
    );
}

#[test]
fn policy_fingerprint_encodes_key_flags() {
    assert_eq!(
        StandardPolicy::POLICY_FINGERPRINT & 1,
        StandardPolicy::ENABLE_POISONING as u64
    );
    assert_eq!(
        HardenedPolicy::POLICY_FINGERPRINT & 1,
        HardenedPolicy::ENABLE_POISONING as u64
    );
}

#[test]
fn policy_marker_is_zero_sized() {
    assert_eq!(core::mem::size_of::<PolicyMarker<StandardPolicy>>(), 0);
    assert_eq!(core::mem::size_of::<PolicyMarker<HardenedPolicy>>(), 0);
}

#[test]
fn policy_fingerprint_does_not_overlap_wake_denominator_and_warm_threshold() {
    struct HighWake;
    impl private::Sealed for HighWake {}
    impl AllocPolicy for HighWake {
        const POLICY_NAME: &'static str = "high_wake";
        const ENABLE_POISONING: bool = false;
        const ZERO_INITIALIZE: bool = false;
        const WAKE_DENOMINATOR: u16 = 0x8000;
        const SEGMENT_POOL_WARM_THRESHOLD: usize = 0;
    }

    struct WarmOne;
    impl private::Sealed for WarmOne {}
    impl AllocPolicy for WarmOne {
        const POLICY_NAME: &'static str = "warm_one";
        const ENABLE_POISONING: bool = false;
        const ZERO_INITIALIZE: bool = false;
        const WAKE_DENOMINATOR: u16 = 0;
        const SEGMENT_POOL_WARM_THRESHOLD: usize = 1;
    }

    struct WarmHuge;
    impl private::Sealed for WarmHuge {}
    impl AllocPolicy for WarmHuge {
        const POLICY_NAME: &'static str = "warm_huge";
        const ENABLE_POISONING: bool = false;
        const ZERO_INITIALIZE: bool = false;
        const WAKE_DENOMINATOR: u16 = 0;
        const SEGMENT_POOL_WARM_THRESHOLD: usize = 256;
    }

    struct Both;
    impl private::Sealed for Both {}
    impl AllocPolicy for Both {
        const POLICY_NAME: &'static str = "both";
        const ENABLE_POISONING: bool = false;
        const ZERO_INITIALIZE: bool = false;
        const WAKE_DENOMINATOR: u16 = 0x8000;
        const SEGMENT_POOL_WARM_THRESHOLD: usize = 1;
    }

    assert_ne!(HighWake::POLICY_FINGERPRINT, WarmOne::POLICY_FINGERPRINT);
    assert_eq!(
        HighWake::POLICY_FINGERPRINT & WarmOne::POLICY_FINGERPRINT,
        0
    );
    assert_eq!(
        Both::POLICY_FINGERPRINT,
        HighWake::POLICY_FINGERPRINT | WarmOne::POLICY_FINGERPRINT
    );
    assert_ne!(WarmHuge::POLICY_FINGERPRINT, 0);
    assert_eq!(
        (WarmHuge::POLICY_FINGERPRINT >> 21) & 0xFF,
        255,
        "warm threshold above 255 must clamp rather than wrap"
    );
}
