//! Exercise the actual domain counter with instrumented atomic operations.
use loom::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};
use mnemosyne_core::{
    AtomicDomainBudget, DomainBudgetCache, DomainBudgetPolicy, HardLimitBytes, MemoryDomainId,
    ReservationBytes, ReservedBytes, SoftLimitBytes,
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

#[test]
fn cached_workers_respect_hard_limit_and_return_all_credit() {
    loom::model(|| {
        let b = Arc::new(AtomicDomainBudget::new(
            MemoryDomainId::HOST_UNIFIED,
            DomainBudgetPolicy {
                soft_limit_bytes: SoftLimitBytes::new(6),
                hard_limit_bytes: HardLimitBytes::new(6),
            },
        ));
        let live = Arc::new(AtomicU64::new(0));

        let other_b = Arc::clone(&b);
        let other_live = Arc::clone(&live);
        let t = thread::spawn(move || {
            let cache = DomainBudgetCache::with_quantum(&other_b, ReservationBytes::new(4));
            if let Some(bytes) = cache.try_reserve(ReservationBytes::new(3)) {
                let held = other_live.fetch_add(bytes.get(), Ordering::AcqRel) + bytes.get();
                assert!(held <= 6);
                assert!(other_b.reserved_bytes().get() <= 6);
                other_live.fetch_sub(bytes.get(), Ordering::AcqRel);
                cache.release(bytes);
            }
        });

        {
            let cache = DomainBudgetCache::with_quantum(&b, ReservationBytes::new(4));
            if let Some(bytes) = cache.try_reserve(ReservationBytes::new(4)) {
                let held = live.fetch_add(bytes.get(), Ordering::AcqRel) + bytes.get();
                assert!(held <= 6);
                assert!(b.reserved_bytes().get() <= 6);
                live.fetch_sub(bytes.get(), Ordering::AcqRel);
                cache.release(bytes);
            }
        }

        t.join().expect("worker");
        assert_eq!(live.load(Ordering::Acquire), 0);
        assert_eq!(b.reserved_bytes().get(), 0);
    });
}
