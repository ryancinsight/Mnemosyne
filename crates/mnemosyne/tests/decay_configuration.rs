#![cfg(not(miri))]

use mnemosyne::{MnemosyneOptions, configure};
use mnemosyne_decay::{
    decay_step_generation, request_decay_step, wait_for_decay_shutdown, wait_for_decay_step,
};
use std::time::Duration;

fn tune(purge_cadence_ms: u64) {
    configure(MnemosyneOptions {
        purge_cadence: Duration::from_millis(purge_cadence_ms),
        ..MnemosyneOptions::default()
    });
}

#[test]
fn configure_reschedules_and_stops_a_sleeping_decay_worker() {
    let deadline = Duration::from_secs(1);
    let initial = decay_step_generation();
    tune(30_000);
    request_decay_step();
    assert!(wait_for_decay_step(initial, deadline));

    let before_retune = decay_step_generation();
    tune(10);
    assert!(wait_for_decay_step(before_retune, deadline));
    tune(0);
    assert!(wait_for_decay_shutdown(deadline));

    // Start with an explicit request made while the worker is disabled.
    let before_restart = decay_step_generation();
    request_decay_step();
    tune(30_000);
    assert!(wait_for_decay_step(before_restart, deadline));
    let before_stop = decay_step_generation();
    tune(0);
    assert!(wait_for_decay_shutdown(deadline));
    assert_eq!(decay_step_generation(), before_stop);
}
