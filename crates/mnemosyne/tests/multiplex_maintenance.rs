//! Integration test for the facade `run_idle_maintenance_if_signaled` seam.

use mnemosyne::{StandardPolicy, run_idle_maintenance_if_signaled};
use mnemosyne_core::{ShardWakeMask, SizeClass, WakeEvent};

#[test]
fn idle_maintenance_if_signaled_fast_paths_and_preserves_non_maintenance_bits() {
    let wake = ShardWakeMask::new();
    let c1 = SizeClass::from_index(1).expect("class 1 exists");

    assert_eq!(
        run_idle_maintenance_if_signaled::<StandardPolicy>(&wake),
        None
    );

    let _ = wake.signal_class(c1);
    let _ = wake.signal_event(WakeEvent::DeviceFenceReady);
    assert_eq!(
        run_idle_maintenance_if_signaled::<StandardPolicy>(&wake),
        None
    );

    let _ = wake.signal_event(WakeEvent::DecayDue);
    let report = run_idle_maintenance_if_signaled::<StandardPolicy>(&wake)
        .expect("DecayDue triggers idle maintenance");
    assert!(report.ran);

    let left = wake.take_all();
    assert!(left.has_class(c1));
    assert!(left.has_event(WakeEvent::DeviceFenceReady));
    assert!(!left.has_event(WakeEvent::DecayDue));
}
