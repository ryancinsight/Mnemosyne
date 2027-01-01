//! Execute the production strong-count transitions on Loom atomics.
use atomic::{AtomicUsize, Ordering::Relaxed};
use loom::{
    sync::{Arc, atomic},
    thread,
};
#[path = "../../../crates/mnemosyne/src/shared/count.rs"]
mod count;

#[test]
fn clone_racing_release_publishes_to_exactly_one_final_owner() {
    let _trace = trace();
    loom::model(|| {
        let state = tracing::info_span!("arrange").in_scope(|| {
            Arc::new((
                AtomicUsize::new(2),
                AtomicUsize::new(0),
                AtomicUsize::new(0),
                AtomicUsize::new(0),
            ))
        });
        let remote = state.clone();
        let t = thread::spawn(move || {
            remote.1.store(17, Relaxed);
            if count::release(&remote.0) {
                assert_eq!(remote.2.load(Relaxed), 29);
                remote.3.fetch_add(1, Relaxed);
            }
        });
        tracing::info_span!("act").in_scope(|| count::retain(&state.0));
        assert!(!count::release(&state.0));
        state.2.store(29, Relaxed);
        if count::release(&state.0) {
            assert_eq!(state.1.load(Relaxed), 17);
            state.3.fetch_add(1, Relaxed);
        }
        t.join().expect("remote owner");
        let _span = tracing::info_span!("assert").entered();
        assert_eq!(state.0.load(Relaxed), 0);
        assert_eq!(state.3.load(Relaxed), 1);
    });
}
#[test]
fn overflow_preserves_live_count() {
    let _trace = trace();
    loom::model(|| {
        let n = tracing::info_span!("arrange").in_scope(|| AtomicUsize::new(usize::MAX - 1));
        tracing::info_span!("act").in_scope(|| count::retain(&n));
        let _span = tracing::info_span!("assert").entered();
        assert!(std::panic::catch_unwind(|| count::retain(&n)).is_err());
        assert_eq!(n.load(Relaxed), usize::MAX);
    });
}

fn trace() -> tracing::subscriber::DefaultGuard {
    tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_test_writer()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    )
}

#[test]
fn unique_observation_acquires_the_other_owners_write_before_join() {
    let _trace = trace();
    loom::model(|| {
        let state = tracing::info_span!("arrange")
            .in_scope(|| Arc::new((AtomicUsize::new(2), AtomicUsize::new(0))));
        let remote = state.clone();
        let writer = thread::spawn(move || {
            remote.1.store(17, Relaxed);
            assert!(!count::release(&remote.0));
        });
        let exclusive = tracing::info_span!("act").in_scope(|| count::unique(&state.0));
        tracing::info_span!("assert").in_scope(|| {
            if exclusive {
                assert_eq!(state.1.load(Relaxed), 17);
            }
            writer.join().expect("writer completes");
            assert!(count::unique(&state.0));
            assert!(count::release(&state.0));
        });
    });
}
