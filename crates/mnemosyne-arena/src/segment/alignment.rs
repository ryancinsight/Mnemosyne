//! Segment alignment arithmetic (delegating to `mnemosyne_core::align`).

/// Align an address up to a given alignment boundary, returning `None` on overflow.
///
/// Forwards to [`mnemosyne_core::align::checked_align_up`], which this crate
/// now calls directly. Deprecated in 0.10.5 and removed in Mnemosyne 0.19.0.
///
/// # Invariants
///
/// `align` must be zero (returns `Some(addr)`) or a power of two.
#[deprecated(
    since = "0.10.5",
    note = "use `mnemosyne_core::align::checked_align_up` (crate `mnemosyne-memory-core`, also at `mnemosyne_core::checked_align_up`); this duplicate is removed in Mnemosyne 0.19.0"
)]
#[inline(always)]
#[must_use]
pub const fn checked_align_up(addr: usize, align: usize) -> Option<usize> {
    mnemosyne_core::align::checked_align_up(addr, align)
}
