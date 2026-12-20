//! Deterministic `no_std` pseudo-random number generation helpers.

/// Default non-zero seed shared by allocator randomization and profiler sampling.
pub const DEFAULT_SEED: u64 = 0x0123_4567_89ab_cdef;

/// Advances a Xorshift64 state by one step without modifying it in place.
///
/// Substitutes [`DEFAULT_SEED`] when `state` is `0` so the generator can never
/// become trapped in the all-zero fixed point.
#[inline]
#[must_use]
pub const fn xorshift64_step(mut state: u64) -> u64 {
    if state == 0 {
        state = DEFAULT_SEED;
    }
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    state
}

/// Advances `state` in place with [`xorshift64_step`] and returns the new value.
#[inline]
pub fn xorshift64_next(state: &mut u64) -> u64 {
    let next = xorshift64_step(*state);
    *state = next;
    next
}

/// Minimal `no_std` Xorshift64 pseudo-random number generator.
///
/// Guarantees a non-zero internal state on construction and step so it cannot
/// stall at the Xorshift64 zero fixed point.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Xorshift64(u64);

impl Xorshift64 {
    /// Creates a generator seeded with `seed`, falling back to [`DEFAULT_SEED`]
    /// when `seed` is `0`.
    #[inline]
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        if seed == 0 {
            Self(DEFAULT_SEED)
        } else {
            Self(seed)
        }
    }

    /// Creates a generator initialized to [`DEFAULT_SEED`].
    #[inline]
    #[must_use]
    pub const fn with_default_seed() -> Self {
        Self(DEFAULT_SEED)
    }

    /// Returns the current internal state word.
    #[inline]
    #[must_use]
    pub const fn state(&self) -> u64 {
        self.0
    }

    /// Advances the generator and returns the next pseudo-random `u64`.
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        xorshift64_next(&mut self.0)
    }
}

impl Default for Xorshift64 {
    #[inline]
    fn default() -> Self {
        Self::with_default_seed()
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_SEED, Xorshift64, xorshift64_next, xorshift64_step};

    #[test]
    fn default_seed_matches_reference_xorshift64_sequence() {
        let mut expected = DEFAULT_SEED;
        expected ^= expected << 13;
        expected ^= expected >> 7;
        expected ^= expected << 17;

        assert_eq!(xorshift64_step(DEFAULT_SEED), expected);

        let mut state = DEFAULT_SEED;
        assert_eq!(xorshift64_next(&mut state), expected);
        assert_eq!(state, expected);

        let mut rng = Xorshift64::with_default_seed();
        assert_eq!(rng.next_u64(), expected);
        assert_eq!(rng.state(), expected);
        assert_ne!(rng.next_u64(), expected);
    }

    #[test]
    fn zero_seed_falls_back_to_default_seed() {
        assert_eq!(Xorshift64::new(0).state(), DEFAULT_SEED);
        assert_eq!(xorshift64_step(0), xorshift64_step(DEFAULT_SEED));

        let mut state = 0;
        assert_eq!(xorshift64_next(&mut state), xorshift64_step(DEFAULT_SEED));
        assert_ne!(state, 0);
    }
}
