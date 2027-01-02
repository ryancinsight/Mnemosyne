//! The process allocator is independent of the storage under test.
use mnemosyne::RegionSlice;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

#[test]
fn prefix_ownership_survives_clone_and_unwind() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_test_writer()
            .without_time()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    #[derive(Clone, Debug)]
    struct Item<'a>(&'a AtomicUsize, usize);
    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, SeqCst);
        }
    }
    let dropped = tracing::info_span!("arrange").in_scope(|| AtomicUsize::new(0));
    let mut data =
        tracing::info_span!("act").in_scope(|| RegionSlice::from_fn(13, |i| Item(&dropped, i * i)));
    let copy = data.clone();
    data[7].1 += 1;
    tracing::info_span!("assert").in_scope(|| {
        assert_eq!((data[7].1, copy[7].1), (50, 49));
        assert_ne!(data.as_ptr(), copy.as_ptr());
        std::thread::scope(|s| {
            s.spawn(move || drop(copy))
                .join()
                .expect("remote destruction must complete")
        });
        assert_eq!(dropped.load(SeqCst), 13);
        drop(data);
        assert_eq!(dropped.load(SeqCst), 26);
        assert!(
            std::panic::catch_unwind(|| RegionSlice::from_fn(17, |i| {
                assert_ne!(i, 5);
                Item(&dropped, i)
            }))
            .is_err()
        );
        assert_eq!(dropped.load(SeqCst), 31);
        let empty = RegionSlice::<usize>::from_fn(0, |_| unreachable!());
        assert!(empty.is_empty());
        assert_eq!(RegionSlice::from_fn(4, |_| ()).len(), 4);
    });
}

#[test]
fn aligned_empty_elements_drop_by_count() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_test_writer()
            .without_time()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    #[repr(align(4096))]
    struct Token;
    impl Drop for Token {
        fn drop(&mut self) {
            DROPS.fetch_add(1, SeqCst);
        }
    }
    let items = tracing::info_span!("arrange").in_scope(|| RegionSlice::from_fn(11, |_| Token));
    assert_eq!(items.as_ptr().addr() % align_of::<Token>(), 0);
    tracing::info_span!("act").in_scope(|| drop(items));
    tracing::info_span!("assert").in_scope(|| {
        assert_eq!(DROPS.load(SeqCst), 11);
        assert!(
            std::panic::catch_unwind(|| RegionSlice::from_fn(8, |i| {
                assert_ne!(i, 3);
                Token
            }))
            .is_err()
        );
        assert_eq!(DROPS.load(SeqCst), 14);
    });
}
