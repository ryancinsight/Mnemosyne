use core::sync::atomic::Ordering;

use crate::control::{Generation, SAMPLE_INTERVAL};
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

pub(crate) fn sample_alloc_inner(
    generation: Generation,
    ptr: *mut u8,
    size: usize,
    leak_active: bool,
) {
    // A user callback can itself reset and re-enable the profiler.
    if !generation.is_current() {
        return;
    }
    let weight = if leak_active {
        size
    } else {
        let Some(mean) = should_sample(generation, size, next_sample_interval) else {
            return;
        };
        poisson_sample_weight(size, mean)
    };

    let Some(stack) = capture_stack(generation) else {
        return;
    };
    if let Some(replaced) = insert_sample(
        generation,
        ptr.addr(),
        Sample {
            size: SampleWeight::new(weight),
            stack,
        },
    ) {
        release_stack(generation, replaced.stack);
    }
}

#[inline]
fn usize_to_f64(value: usize) -> f64 {
    let wide = u64::try_from(value).unwrap_or(u64::MAX);
    let hi = u32::try_from(wide >> 32).unwrap_or(u32::MAX);
    let lo = u32::try_from(wide & u64::from(u32::MAX)).unwrap_or(u32::MAX);
    f64::from(hi) * 4_294_967_296.0 + f64::from(lo)
}

/// Horvitz–Thompson unsampling weight `s / (1 - exp(-s / T))` for a byte-Poisson
/// sample of size `s` taken under mean interval `T`.
pub(super) fn poisson_sample_weight(size: usize, mean: usize) -> usize {
    if size == 0 {
        return 0;
    }
    if mean <= 1 {
        return size;
    }
    let size_f64 = usize_to_f64(size);
    let ratio = size_f64 / usize_to_f64(mean);
    if ratio >= 40.0 {
        return size;
    }
    let denom = -(-ratio).exp_m1();
    if denom <= 0.0 || !denom.is_finite() {
        return size;
    }
    let raw_weight = size_f64 / denom;
    core::time::Duration::try_from_secs_f64(raw_weight.round())
        .ok()
        .and_then(|d| usize::try_from(d.as_secs()).ok())
        .unwrap_or(usize::MAX)
        .max(size)
}

#[inline]
fn should_sample(
    generation: Generation,
    size: usize,
    draw_interval: impl FnOnce(usize) -> usize,
) -> Option<usize> {
    // If the debit acquired a new session's epoch, an old callback must
    // not install a replacement interval for that session.
    if debit_sampling_budget(size) || !generation.is_current() {
        return None;
    }
    // The triggering allocation reached the old boundary. The replacement
    // interval starts at the end of this allocation.
    let mean = SAMPLE_INTERVAL.load(Ordering::Relaxed);
    set_sampling_budget(draw_interval(mean));
    Some(mean)
}

pub(crate) fn sample_free_inner(generation: Generation, ptr: *mut u8) {
    let removed = remove_sample(generation, ptr.addr());
    if let Some(sample) = removed {
        release_stack(generation, sample.stack);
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

        let generation = Generation::current().expect("no concurrent reset");
        assert!(should_sample(generation, 400, |_| 700).is_some());
        assert!(should_sample(generation, 400, |_| unreachable!()).is_none());
        assert!(should_sample(generation, 300, |_| 700).is_some());
    }

    #[test]
    fn stale_debit_cannot_seed_the_next_session() {
        let _lock = crate::tests::lock_profiler_state();
        let old = Generation::current().expect("no concurrent reset");
        crate::control::reset_profiler_state();
        crate::enable_profiling(mnemosyne_core::SampleInterval::new(1024));
        assert!(should_sample(old, 1, |_| unreachable!()).is_none());
        let new = Generation::current().expect("no concurrent reset");
        assert_eq!(should_sample(new, 1, |_| 512), Some(1024));
        crate::control::reset_profiler_state();
    }

    #[test]
    fn poisson_sample_weight_matches_horvitz_thompson_estimator() {
        const MEAN: usize = 512 * 1024;
        assert_eq!(poisson_sample_weight(0, MEAN), 0);
        assert_eq!(poisson_sample_weight(64, 0), 64);
        assert_eq!(poisson_sample_weight(64, 1), 64);

        let w_small = poisson_sample_weight(64, MEAN);
        assert!(
            w_small.abs_diff(524_320) <= 2,
            "64 B @ 512 KiB expected ~524_320, got {w_small}"
        );
        let w_mean = poisson_sample_weight(MEAN, MEAN);
        assert!(
            w_mean.abs_diff(829_411) <= 2,
            "512 KiB @ 512 KiB expected ~829_411, got {w_mean}"
        );
        assert_eq!(
            poisson_sample_weight(64 * 1024 * 1024, MEAN),
            64 * 1024 * 1024
        );

        // Expected weighted bytes E[I * w(s)] = p(s) * w(s) must equal true bytes s.
        for size in [
            1usize, 16, 64, 512, 4_096, 65_536, MEAN, 1_048_576, 67_108_864,
        ] {
            let ratio = usize_to_f64(size) / usize_to_f64(MEAN);
            let p = if ratio >= 40.0 {
                1.0
            } else {
                -(-ratio).exp_m1()
            };
            let expected = p * usize_to_f64(poisson_sample_weight(size, MEAN));
            let rel_err = (expected - usize_to_f64(size)).abs() / usize_to_f64(size);
            assert!(rel_err < 0.001, "size {size}: relative error {rel_err}");
        }
    }

    #[test]
    fn poisson_weighting_keeps_small_and_large_sites_unbiased() {
        const MEAN: usize = 2_048;
        const SMALL_SIZE: usize = 64;
        const SMALL_COUNT: usize = 8_192; // 512 KiB total
        const LARGE_SIZE: usize = 4_096;
        const LARGE_COUNT: usize = 128; // 512 KiB total

        let mut rng = mnemosyne_core::prng::Xorshift64::new(0x5eed_cafe_1234_5678);
        let draw = |r: &mut mnemosyne_core::prng::Xorshift64| {
            let u = (usize_to_f64(usize::try_from(r.next_u64() >> 12).unwrap_or(0))
                / usize_to_f64(1usize << 52))
            .max(1e-9);
            let raw = -u.ln() * usize_to_f64(MEAN);
            core::time::Duration::try_from_secs_f64(raw)
                .ok()
                .and_then(|d| usize::try_from(d.as_secs()).ok())
                .unwrap_or(MEAN)
        };
        let mut budget = draw(&mut rng);
        let mut small_total = 0usize;
        let mut large_total = 0usize;
        for step in 0..SMALL_COUNT {
            if step % (SMALL_COUNT / LARGE_COUNT) == 0 {
                if budget <= LARGE_SIZE {
                    large_total += poisson_sample_weight(LARGE_SIZE, MEAN);
                    budget = draw(&mut rng);
                } else {
                    budget -= LARGE_SIZE;
                }
            }
            if budget <= SMALL_SIZE {
                small_total += poisson_sample_weight(SMALL_SIZE, MEAN);
                budget = draw(&mut rng);
            } else {
                budget -= SMALL_SIZE;
            }
        }
        let sum = usize_to_f64(small_total + large_total);
        let small_share = usize_to_f64(small_total) / sum;
        assert!(
            (0.35..=0.65).contains(&small_share),
            "expected ~50% share for equal-byte sites, got small={small_total}, large={large_total} ({small_share:.3})"
        );
    }
}
