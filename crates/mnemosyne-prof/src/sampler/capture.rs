use super::StackId;
use super::frame_ptr::FramePtr;
use super::stack_interner::intern_stack;
use crate::control::Generation;

/// Maximum captured stack depth (instruction pointers per sample).
pub(super) const MAX_STACK_FRAMES: usize = 32;

pub(super) fn capture_stack(generation: Generation) -> Option<StackId> {
    let (frames, len) = capture_stack_frames();
    // `len <= MAX_STACK_FRAMES` by construction; `get` keeps a slice-index
    // panic off the allocation path.
    intern_stack(generation, frames.get(..len).unwrap_or(&frames))
}

fn capture_stack_frames() -> ([FramePtr; MAX_STACK_FRAMES], usize) {
    let mut frames = [FramePtr::NULL; MAX_STACK_FRAMES];
    let mut len = 0usize;

    backtrace::trace(|frame| {
        let ip = FramePtr::new(frame.ip());
        if !ip.is_null() {
            let Some(slot) = frames.get_mut(len) else {
                return false;
            };
            *slot = ip;
            len += 1;
        }
        len < MAX_STACK_FRAMES
    });

    (frames, len)
}

static NEXT_RNG_SEED_COUNTER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

#[inline]
fn splitmix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub(super) fn next_sample_interval(mean: usize) -> usize {
    std::thread_local! {
        static RNG: core::cell::Cell<Option<mnemosyne_core::prng::Xorshift64>> =
            const { core::cell::Cell::new(None) };
    }
    RNG.try_with(|rng_state| {
        let mut rng = rng_state.get().unwrap_or_else(|| {
            let counter = NEXT_RNG_SEED_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            let tls_addr = u64::try_from(core::ptr::from_ref(rng_state).addr()).unwrap_or(0);
            let seed = splitmix64(counter.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ tls_addr);
            mnemosyne_core::prng::Xorshift64::new(seed)
        });
        let state = rng.next_u64();
        rng_state.set(Some(rng));

        let u = (state as f64) / (u64::MAX as f64);
        let u = if u < 1e-9 { 1e-9 } else { u };
        (-u.ln() * mean as f64) as usize
    })
    .unwrap_or(mean)
}

#[cfg(test)]
mod tests {
    use super::next_sample_interval;

    #[test]
    fn sampler_rng_produces_distinct_sequences_per_thread() {
        let draw = || {
            std::thread::spawn(|| {
                core::array::from_fn::<_, 4, _>(|_| next_sample_interval(524_288))
            })
            .join()
            .expect("sampler RNG worker thread panicked")
        };
        let seq_a = draw();
        let seq_b = draw();
        assert_ne!(
            seq_a, seq_b,
            "independent threads must not share identical sampler interval sequences"
        );
    }
}
