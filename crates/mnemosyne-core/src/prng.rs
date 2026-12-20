//! Deterministic `no_std` pseudo-random number generation helpers.

use core::num::NonZeroU64;

/// Default non-zero seed shared by allocator randomization and profiler sampling.
pub const DEFAULT_SEED: u64 = 0x0123_4567_89ab_cdef;

/// [`DEFAULT_SEED`] as a [`NonZeroU64`] for const initialization of [`Xorshift64`].
pub const DEFAULT_SEED_NON_ZERO: NonZeroU64 = match NonZeroU64::new(DEFAULT_SEED) {
    Some(seed) => seed,
    None => unreachable!(),
};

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
pub struct Xorshift64(NonZeroU64);

const _: () =
    assert!(core::mem::size_of::<Option<Xorshift64>>() == core::mem::size_of::<Xorshift64>());

impl Xorshift64 {
    /// Creates a generator seeded with `seed`, falling back to [`DEFAULT_SEED`]
    /// when `seed` is `0`.
    #[inline]
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        match NonZeroU64::new(seed) {
            Some(non_zero) => Self(non_zero),
            None => Self(DEFAULT_SEED_NON_ZERO),
        }
    }

    /// Creates a generator from a pre-validated non-zero seed.
    #[inline]
    #[must_use]
    pub const fn from_non_zero(seed: NonZeroU64) -> Self {
        Self(seed)
    }

    /// Creates a generator initialized to [`DEFAULT_SEED`].
    #[inline]
    #[must_use]
    pub const fn with_default_seed() -> Self {
        Self(DEFAULT_SEED_NON_ZERO)
    }

    /// Returns the current non-zero internal state word.
    #[inline]
    #[must_use]
    pub const fn state_non_zero(&self) -> NonZeroU64 {
        self.0
    }

    /// Returns the current internal state word.
    #[inline]
    #[must_use]
    pub const fn state(&self) -> u64 {
        self.0.get()
    }

    /// Advances the generator and returns the next pseudo-random `u64`.
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let next = xorshift64_step(self.0.get());
        // Xorshift64 is invertible over GF(2)^64, so `next` is non-zero; the
        // fallback avoids `unsafe` and panicking unwraps.
        let non_zero = NonZeroU64::new(next).unwrap_or(DEFAULT_SEED_NON_ZERO);
        self.0 = non_zero;
        non_zero.get()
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
    use core::num::NonZeroU64;

    use super::{
        DEFAULT_SEED, DEFAULT_SEED_NON_ZERO, Xorshift64, xorshift64_next, xorshift64_step,
    };

    #[test]
    fn default_seed_matches_reference_xorshift64_sequence() {
        let mut expected = DEFAULT_SEED;
        expected ^= expected << 13;
        expected ^= expected >> 7;
        expected ^= expected << 17;

        assert_eq!(xorshift64_step(DEFAULT_SEED), expected);
        assert_eq!(DEFAULT_SEED_NON_ZERO.get(), DEFAULT_SEED);

        let mut state = DEFAULT_SEED;
        assert_eq!(xorshift64_next(&mut state), expected);
        assert_eq!(state, expected);

        let mut rng = Xorshift64::with_default_seed();
        assert_eq!(rng.state_non_zero(), DEFAULT_SEED_NON_ZERO);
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

        let custom = NonZeroU64::new(42).expect("literal is non-zero");
        assert_eq!(Xorshift64::from_non_zero(custom).state_non_zero(), custom);
    }
}
