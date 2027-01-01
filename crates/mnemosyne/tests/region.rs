//! The process-wide hooks are private to this integration executable.
use mnemosyne::{Region, RegionError};
use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

static BASE: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(0);
static FREED: AtomicUsize = AtomicUsize::new(0);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static FREES: AtomicUsize = AtomicUsize::new(0);
unsafe extern "C" fn allocated(p: *mut c_void, n: usize) {
    BASE.store(p.addr(), SeqCst);
    SIZE.store(n, SeqCst);
    ALLOCS.fetch_add(1, SeqCst);
}
unsafe extern "C" fn freed(p: *mut c_void, _: usize) {
    FREED.store(p.addr(), SeqCst);
    FREES.fetch_add(1, SeqCst);
}
struct Hooks;
impl Drop for Hooks {
    fn drop(&mut self) {
        mnemosyne::register_alloc_hook(None);
        mnemosyne::register_free_hook(None);
    }
}

fn exercise<const ALIGN: usize>(count: usize) {
    let before = ALLOCS.load(SeqCst);
    let region =
        tracing::info_span!("act", ALIGN, count).in_scope(|| Region::<usize, ALIGN>::new(count));
    let p = region.as_ptr();
    let start = p.addr();
    let size = count * size_of::<usize>();
    let base = BASE.load(SeqCst);
    tracing::info_span!("assert").in_scope(|| {
        assert_eq!(size_of_val(&region), 2 * size_of::<usize>());
        assert_eq!(region.len(), count);
        assert_eq!(start % ALIGN, 0);
        assert!(p.is_aligned());
        assert_eq!(ALLOCS.load(SeqCst), before + 1);
        assert!(start >= base && start + size <= base + SIZE.load(SeqCst));
        if ALIGN <= mnemosyne_core::constants::SEGMENT_SIZE {
            assert_eq!(start, base);
            assert_eq!(SIZE.load(SeqCst), size);
        }
        for i in 0..count {
            // SAFETY: unique in-bounds writes to each uninitialized word.
            unsafe { p.add(i).write(17 + i) };
        }
        std::thread::spawn(move || {
            for i in 0..region.len() {
                // SAFETY: every word was initialized before moving the owner.
                assert_eq!(unsafe { region.as_ptr().add(i).read() }, 17 + i);
            }
        })
        .join()
        .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
        assert_eq!(FREES.load(SeqCst), before + 1);
        assert_eq!(FREED.load(SeqCst), base);
    });
}

#[test]
fn regions_preserve_layout_and_ownership() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_test_writer()
            .without_time()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    let _guard = tracing::info_span!("arrange").in_scope(|| {
        mnemosyne::register_alloc_hook(Some(allocated));
        mnemosyne::register_free_hook(Some(freed));
        Hooks
    });
    let empty = Region::<u32, 4194304>::new(0);
    assert!(empty.is_empty());
    assert_eq!(empty.as_ptr().addr() % 4194304, 0);
    let zst = Region::<(), 256>::new(usize::MAX);
    assert_eq!(zst.len(), usize::MAX);
    assert_eq!(zst.as_ptr().addr() % 256, 0);
    assert!(matches!(
        Region::<usize>::try_new(usize::MAX),
        Err(RegionError::InvalidLayout)
    ));
    assert!(matches!(
        Region::<u8, 3>::try_new(4),
        Err(RegionError::InvalidLayout)
    ));
    assert_eq!(ALLOCS.load(SeqCst), 0);
    drop((empty, zst));
    assert_eq!(FREES.load(SeqCst), 0);
    exercise::<1>(7);
    exercise::<64>(9);
    exercise::<2097152>(5);
    exercise::<4194304>(11);
}
