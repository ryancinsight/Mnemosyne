use core::sync::atomic::Ordering;

use crate::control::SAMPLE_INTERVAL;
use crate::tls::{debit_sampling_budget, set_sampling_budget};

use super::capture::{capture_stack, next_sample_interval};
use super::stack_interner::{release_stack, reset_stack_interner_state};
use super::store::{Sample, insert_sample, remove_sample, reset_active_samples};

/// Reset the sampler state (active samples).
pub(crate) fn reset_sampler_state() {
    reset_active_samples();
    reset_stack_interner_state();
}

pub(crate) fn sample_alloc_inner(ptr: *mut u8, size: usize, leak_active: bool) {
    if !leak_active {
        if debit_sampling_budget(size) {
            return;
        }
        // The triggering allocation has already reached the old boundary.
        // The replacement interval starts at the end of this allocation.
        let mean = SAMPLE_INTERVAL.load(Ordering::Relaxed);
        set_sampling_budget(next_sample_interval(mean));
    }

    let stack = capture_stack();
    if let Some(replaced) = insert_sample(ptr as usize, Sample { size, stack }) {
        release_stack(replaced.stack);
    }
}

pub(crate) fn sample_free_inner(ptr: *mut u8) {
    let removed = remove_sample(ptr as usize);
    if let Some(sample) = removed {
        release_stack(sample.stack);
    }
}
