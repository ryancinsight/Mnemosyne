//! Core must retain the actual allocator supplied by an application.
use mnemosyne_core::region::{ByteRegion, Region, RegionSlice, policy::Bound};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

#[derive(Default)]
struct Receipt {
    acquired: AtomicUsize,
    released: AtomicUsize,
    bytes: AtomicUsize,
    align: AtomicUsize,
}

struct Application<'a>(&'a Receipt);

// SAFETY: delegate unchanged to System. The audit records only pointer
// addresses and sizes and never allocates or unwinds in the callbacks.
unsafe impl GlobalAlloc for Application<'_> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller supplies a valid nonempty layout.
        let p = unsafe { System.alloc(layout) };
        self.0.acquired.store(p.addr(), SeqCst);
        self.0.bytes.store(layout.size(), SeqCst);
        self.0.align.store(layout.align(), SeqCst);
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        if self.0.bytes.load(SeqCst) == layout.size() && self.0.align.load(SeqCst) == layout.align()
        {
            self.0.released.store(p.addr(), SeqCst);
        }
        // SAFETY: the caller transfers the original live System allocation.
        unsafe { System.dealloc(p, layout) };
    }
}

fn application(receipt: &Receipt) -> Bound<Application<'_>> {
    // SAFETY: System allocations never point into the movable receipt handle.
    unsafe { Bound::new(Application(receipt)) }
}

#[test]
fn distinct_application_allocators_survive_transfer_and_remote_release() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_test_writer()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    let (a, b, c) = tracing::info_span!("arrange")
        .in_scope(|| (Receipt::default(), Receipt::default(), Receipt::default()));
    tracing::info_span!("act").in_scope(|| {
        let values = RegionSlice::from_fn_in(17, |i| 3 * i + 1, application(&a));
        let bytes = ByteRegion::try_new_in(19, 2 * mnemosyne_core::SEGMENT_ALIGN, application(&b))
            .expect("overaligned bytes");
        assert_eq!(
            bytes.as_ptr().addr() % (2 * mnemosyne_core::SEGMENT_ALIGN),
            0
        );
        let typed = Region::<usize, 64, _>::try_new_in(7, application(&c)).expect("typed storage");
        let (base, n, policy) = typed.into_raw_parts();
        // SAFETY: the three parts come directly from the matching owner.
        let restored = unsafe { Region::<usize, 64, _>::from_raw_parts(base, n, policy) };
        std::thread::scope(|s| {
            s.spawn(move || {
                assert_eq!((values[0], values[16]), (1, 49));
                assert_eq!(restored.len(), 7);
                drop((values, bytes, restored));
            });
        });
    });
    tracing::info_span!("assert").in_scope(|| {
        for r in [&a, &b, &c] {
            let address = r.acquired.load(SeqCst);
            assert_ne!(address, 0);
            assert_eq!(address, r.released.load(SeqCst));
        }
        assert_eq!(a.bytes.load(SeqCst), 17 * size_of::<usize>());
        assert_eq!(b.bytes.load(SeqCst), 19 + mnemosyne_core::SEGMENT_ALIGN);
        assert_eq!(c.align.load(SeqCst), 64);
        assert_eq!(size_of::<RegionSlice<usize>>(), 2 * size_of::<usize>());
    });
}
