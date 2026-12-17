use core::sync::atomic::Ordering;

use crate::control::SAMPLE_INTERVAL;
use crate::tls::{debit_sampling_budget, set_sampling_budget};
use mnemosyne_core::SampleWeight;

use super::capture::{capture_stack, next_sample_interval};
use super::stack_interner::{release_stack, reset_stack_interner_state};
use super::store::{Sample, insert_sample, remove_sample, reset_active_samples};

/// Reset the sampler state (active samples).
pub(crate) fn reset_sampler_state() {
    reset_active_samples();
    reset_stack_interner_state();
}

pub(crate) fn sample_alloc_inner(ptr: *mut u8, size: usize, leak_active: bool) {
    if !leak_active && !should_sample(size, next_sample_interval) {
        return;
    }

    let stack = capture_stack();
    if let Some(replaced) = insert_sample(
        ptr as usize,
        Sample {
            size: SampleWeight::new(size),
            stack,
        },
    ) {
        release_stack(replaced.stack);
    }
}

#[inline]
fn should_sample(size: usize, draw_interval: impl FnOnce(usize) -> usize) -> bool {
    if debit_sampling_budget(size) {
        return false;
    }
    // The triggering allocation reached the old boundary. The replacement
    // interval starts at the end of this allocation.
    let mean = SAMPLE_INTERVAL.load(Ordering::Relaxed);
    set_sampling_budget(draw_interval(mean));
    true
}

pub(crate) fn sample_free_inner(ptr: *mut u8) {
    let removed = remove_sample(ptr as usize);
    if let Some(sample) = removed {
        release_stack(sample.stack);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sampled_allocation_does_not_debit_the_replacement_interval() {
        // Keep unrelated profiler tests from invalidating this thread's
        // budget by publishing a new sampling epoch between allocations.
        let _guard = crate::tests::lock_profiler_state();

        assert!(should_sample(400, |_| 700));
        assert!(!should_sample(400, |_| panic!(
            "the new interval still has room"
        )));
        assert!(should_sample(300, |_| 700));
    }
}
