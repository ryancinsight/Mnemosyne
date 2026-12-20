//! Segment alignment arithmetic (delegating to `mnemosyne_core::align`).

/// Align an address up to a given alignment boundary, returning `None` on overflow.
///
/// Delegates to [`mnemosyne_core::align::checked_align_up`]. Kept as a thin
/// forwarding wrapper so `cargo-semver-checks` continues to see the function
/// item at this path across crates.
///
/// # Invariants
///
/// `align` must be zero (returns `Some(addr)`) or a power of two.
#[inline(always)]
#[must_use]
pub const fn checked_align_up(addr: usize, align: usize) -> Option<usize> {
    mnemosyne_core::align::checked_align_up(addr, align)
}
