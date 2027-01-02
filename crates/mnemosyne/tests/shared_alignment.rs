//! The provider's segment size must not cap Rust payload alignment.
use mnemosyne::Shared;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

#[repr(align(2097152))]
struct AtLimit;
#[repr(align(4194304))]
struct AboveLimit;
#[repr(align(4194304))]
struct Payload(u64);
static DROPPED: AtomicUsize = AtomicUsize::new(0);
impl Drop for Payload {
    fn drop(&mut self) {
        assert_eq!(self.0, 0xabcde);
        DROPPED.fetch_add(1, SeqCst);
    }
}

fn exercise<T: Send + Sync + 'static>(value: T) {
    let owner =
        tracing::info_span!("act", alignment = align_of::<T>()).in_scope(|| Shared::new(value));
    let address = std::ptr::from_ref(&*owner).addr();
    let last = owner.clone();
    drop(owner);
    tracing::info_span!("assert").in_scope(|| {
        assert_eq!(size_of_val(&last), size_of::<usize>());
        assert_eq!(address % align_of::<T>(), 0);
        assert_eq!(address, std::ptr::from_ref(&*last).addr());
        std::thread::spawn(move || drop(last))
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
    });
}

#[test]
fn shared_preserves_extended_alignment() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_test_writer()
            .without_time()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    let worker = tracing::info_span!("arrange")
        .in_scope(|| std::thread::Builder::new().stack_size(256 * 1024 * 1024));
    let subscriber = tracing::dispatcher::get_default(Clone::clone);
    worker
        .spawn(move || {
            tracing::dispatcher::with_default(&subscriber, || {
                exercise(AtLimit);
                exercise(AboveLimit);
                exercise(Payload(0xabcde));
                assert_eq!(DROPPED.load(SeqCst), 1);
            })
        })
        .expect("large value stack")
        .join()
        .expect("extended payloads");
}
