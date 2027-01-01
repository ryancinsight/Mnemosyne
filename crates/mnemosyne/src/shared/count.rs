//! Each owner holds one count. A borrowed owner prevents resurrection.
use super::atomic::{
    AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
    fence,
};

/// A successful CAS linearizes the clone. Existing ownership supplies the
/// lifetime guarantee, so no synchronization is needed to read the count.
/// Check before publication so even a caught overflow cannot wrap the count.
#[inline]
pub(super) fn retain(count: &AtomicUsize) {
    let mut current = count.load(Relaxed);
    loop {
        assert!(current < usize::MAX, "shared owner count overflow");
        let next = current + 1;
        match count.compare_exchange_weak(current, next, Relaxed, Relaxed) {
            Ok(_) => return,
            Err(actual) => current = actual,
        }
    }
}

/// The sole 1 → 0 transition wins destruction. All modifications after
/// initialization are RMWs, so the final acquire fence observes every
/// preceding release sequence, including through intervening clones.
#[inline]
pub(super) fn release(count: &AtomicUsize) -> bool {
    if count.fetch_sub(1, Release) != 1 {
        return false;
    }
    fence(Acquire);
    true
}
