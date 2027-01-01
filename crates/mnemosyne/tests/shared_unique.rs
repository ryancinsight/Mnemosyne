//! Copy-on-write consumers must never mutate an aliased payload.
use mnemosyne::{Shared, counting::measure};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

#[test]
fn projection_tracks_remote_owners_without_moving_the_payload() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_test_writer()
            .without_time()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    let mut owner = tracing::info_span!("arrange").in_scope(|| Shared::new(AtomicUsize::new(17)));
    let address = std::ptr::from_ref(&*owner);
    let other = owner.clone();
    tracing::info_span!("act").in_scope(|| {
        assert!(!Shared::is_unique(&owner));
        assert!(Shared::get_mut(&mut owner).is_none());
        std::thread::spawn(move || other.store(29, Relaxed))
            .join()
            .expect("writer completes");
    });
    tracing::info_span!("assert").in_scope(|| {
        let (old, traffic) = measure(|| {
            assert!(Shared::is_unique(&owner));
            let slot = Shared::get_mut(&mut owner).expect("only surviving owner");
            std::mem::replace(slot.get_mut(), 43)
        });
        assert_eq!(
            (
                traffic.allocations,
                traffic.deallocations,
                traffic.reallocations
            ),
            (0, 0, 0)
        );
        assert_eq!(old, 29);
        assert_eq!(owner.load(Relaxed), 43);
        assert_eq!(address, std::ptr::from_ref(&*owner));
        let copy = owner.clone();
        assert_eq!(copy.load(Relaxed), 43);
        assert!(Shared::get_mut(&mut owner).is_none());
    });
}

#[global_allocator]
static HOST: mnemosyne::counting::CountingAllocator<std::alloc::System> =
    mnemosyne::counting::CountingAllocator::new(std::alloc::System);
