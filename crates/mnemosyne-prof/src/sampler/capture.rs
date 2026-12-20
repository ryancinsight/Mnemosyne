use super::StackId;
use super::frame_ptr::FramePtr;
use super::stack_interner::intern_stack;

/// Maximum captured stack depth (instruction pointers per sample).
pub(super) const MAX_STACK_FRAMES: usize = 32;

pub(super) fn capture_stack() -> StackId {
    let (frames, len) = capture_stack_frames();
    intern_stack(&frames[..len])
}

fn capture_stack_frames() -> ([FramePtr; MAX_STACK_FRAMES], usize) {
    let mut frames = [FramePtr::NULL; MAX_STACK_FRAMES];
    let mut len = 0usize;

    backtrace::trace(|frame| {
        let ip = FramePtr::new(frame.ip());
        if !ip.is_null() {
            if len == MAX_STACK_FRAMES {
                return false;
            }
            frames[len] = ip;
            len += 1;
        }
        len < MAX_STACK_FRAMES
    });

    (frames, len)
}

pub(super) fn next_sample_interval(mean: usize) -> usize {
    std::thread_local! {
        static RNG: core::cell::Cell<u64> = const { core::cell::Cell::new(mnemosyne_core::prng::DEFAULT_SEED) };
    }
    RNG.with(|rng_state| {
        let mut state = rng_state.get();
        if state == 0 {
            state = mnemosyne_core::prng::DEFAULT_SEED
                ^ (std::time::SystemTime::now()
                    .duration_since(std::time::SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as u64);
        }
        state = mnemosyne_core::prng::xorshift64_step(state);
        rng_state.set(state);

        let u = (state as f64) / (u64::MAX as f64);
        let u = if u < 1e-9 { 1e-9 } else { u };
        (-u.ln() * mean as f64) as usize
    })
}
