//! Exercise the actual domain counter with instrumented atomic operations.
use loom::{sync::Arc, thread};
use mnemosyne_core::{
    AtomicDomainBudget, DomainBudgetPolicy, MemoryDomainId, ReservationBytes, ReservedBytes,
};

#[test]
fn last_byte_has_one_winner() {
    loom::model(|| {
        let b = Arc::new(AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy::unlimited(),
        ));
        let base = ReservationBytes::new(u64::MAX - 1);
        assert!(b.try_reserve(base).is_some());
        let other = Arc::clone(&b);
        let one = ReservationBytes::new(1);
        let t = thread::spawn(move || other.try_reserve(one));
        let a = b.try_reserve(one);
        let c = t.join().expect("worker");
        assert_ne!(a.is_some(), c.is_some());
        assert_eq!(a.or(c), Some(ReservedBytes::new(u64::MAX)));
        b.release(one);
        assert_eq!(b.reserved_bytes().get(), base.get());
    });
}

#[test]
fn release_racing_readmission_preserves_accounting() {
    loom::model(|| {
        let b = Arc::new(AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy::unlimited(),
        ));
        let all = ReservationBytes::new(u64::MAX);
        assert!(b.try_reserve(all).is_some());
        let other = Arc::clone(&b);
        let t = thread::spawn(move || other.release(all));
        let accepted = b.try_reserve(ReservationBytes::new(7));
        t.join().expect("worker");
        assert_eq!(b.reserved_bytes(), accepted.unwrap_or_default());
        if let Some(total) = accepted {
            assert_eq!(total, ReservedBytes::new(7));
        }
    });
}
