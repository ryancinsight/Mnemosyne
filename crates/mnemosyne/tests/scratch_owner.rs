//! Separate executable: the observer hooks are process wide.
use mnemosyne::{
    AlignedVec, ScratchBank, ScratchPool,
    counting::{AllocationDelta, CountingAllocator, measure},
};
use std::{
    alloc::System,
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};
#[global_allocator]
static HOST: CountingAllocator<System> = CountingAllocator::new(System);
static ALLOC: AtomicUsize = AtomicUsize::new(0);
static FREE: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);
static RELEASE: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn allocation(ptr: *mut c_void, n: usize) {
    BASE.store(ptr.addr(), SeqCst);
    SIZE.store(n, SeqCst);
    ALLOC.fetch_add(1, SeqCst);
}
unsafe extern "C" fn release(ptr: *mut c_void, _: usize) {
    RELEASE.store(ptr.addr(), SeqCst);
    FREE.fetch_add(1, SeqCst);
}
struct Hooks;
impl Drop for Hooks {
    fn drop(&mut self) {
        mnemosyne::register_alloc_hook(None);
        mnemosyne::register_free_hook(None);
    }
}

fn observe<R>(expected: (usize, usize), body: impl FnOnce() -> R) -> R {
    let a = ALLOC.load(SeqCst);
    let f = FREE.load(SeqCst);
    let (value, host) = measure(body);
    assert_eq!(
        (ALLOC.load(SeqCst) - a, FREE.load(SeqCst) - f, host),
        (expected.0, expected.1, AllocationDelta::default())
    );
    value
}

#[test]
fn scratch_uses_bound_provider() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_test_writer()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    let arrange = tracing::info_span!("arrange").entered();
    drop(mnemosyne::Region::<usize, 64>::new(17));
    mnemosyne::register_alloc_hook(Some(allocation));
    mnemosyne::register_free_hook(Some(release));
    let _hooks = Hooks;
    drop(arrange);
    let act = tracing::info_span!("act").entered();
    let mut values = observe((1, 0), || AlignedVec::<usize>::zeroed(17));
    assert_eq!(values.as_ptr().addr(), BASE.load(SeqCst));
    assert_eq!(SIZE.load(SeqCst), 17 * size_of::<usize>());
    values[16] = 41;
    assert_eq!(values[16], 41);
    observe((0, 1), || drop(values));
    assert_eq!(RELEASE.load(SeqCst), BASE.load(SeqCst));
    let mut fallible = observe((1, 0), || {
        AlignedVec::<usize>::try_zeroed(5).expect("valid length")
    });
    assert_eq!(fallible.as_slice(), &[0; 5]);
    fallible[4] = 37;
    let before = fallible.as_ptr();
    observe((0, 0), || {
        assert!(matches!(
            fallible.try_reserve_exact(usize::MAX),
            Err(mnemosyne::scratch::AlignedAllocError::CapacityOverflow)
        ));
        assert!(matches!(
            AlignedVec::<usize>::try_zeroed(usize::MAX),
            Err(mnemosyne::scratch::aligned_vec::AlignedAllocError::CapacityOverflow)
        ));
    });
    assert_eq!(fallible.as_ptr(), before);
    let (growth, host) = measure(|| fallible.try_reserve_exact(23));
    growth.expect("valid growth");
    assert_eq!(host, AllocationDelta::default());
    assert_eq!(fallible.as_slice(), &[0, 0, 0, 0, 37]);
    assert!(fallible.capacity() >= 28);
    observe((0, 1), || drop(fallible));
    let empty = observe((0, 0), || {
        AlignedVec::<usize>::try_with_capacity(0).expect("empty")
    });
    observe((0, 0), || drop(empty));
    let pool = const { ScratchPool::<usize>::new() };
    let address = observe((1, 0), || {
        pool.with_scratch(17, |s| {
            s[16] = 37;
            s.as_ptr()
        })
    });
    observe((0, 0), || {
        pool.with_scratch(17, |s| {
            assert_eq!(address, s.as_ptr());
            s[16] = 53;
            assert_eq!(s[16], 53)
        })
    });
    observe((0, 1), || drop(pool));
    let bank = const { ScratchBank::<usize, 2>::new() };
    observe((1, 0), || bank.with_scratch::<1, _>(17, |s| s[16] = 87));
    observe((0, 1), || drop(bank));
    let v: mnemosyne::scratch::aligned_vec::AlignedVec<_> =
        observe((1, 0), || mnemosyne::aligned_vec![3usize, 5, 7]);
    observe((0, 1), || assert_eq!(v.into_iter().sum::<usize>(), 15));
    lifecycle();
    #[cfg(feature = "bytemuck")]
    {
        conversion();
        extended_alignment();
    }
    drop(act);
    let _assert = tracing::info_span!("assert").entered();
    assert_eq!(size_of::<AlignedVec<usize>>(), 3 * size_of::<usize>());
    assert_eq!(ALLOC.load(SeqCst), FREE.load(SeqCst));
}

fn nested(pool: &ScratchPool<usize>, depth: usize) {
    pool.with_scratch(17, |s| {
        s[16] = depth + 17;
        if depth < mnemosyne::MAX_POOL_SLOTS {
            nested(pool, depth + 1);
        }
        assert_eq!(s[16], depth + 17);
    });
}

fn lifecycle() {
    let pool = ScratchPool::<usize>::new();
    observe((mnemosyne::MAX_POOL_SLOTS + 1, 1), || nested(&pool, 0));
    assert_eq!(pool.borrow_depth(), 0);
    observe((0, mnemosyne::MAX_POOL_SLOTS), || pool.shrink_all_slots());
    // SAFETY: every slot is initialized before the callback returns.
    unsafe {
        observe((1, 0), || {
            pool.with_scratch_uninit(17, |s| {
                for i in 0..17 {
                    s.cast::<usize>().add(i).write(i + 1);
                }
            })
        });
    }
    observe((0, 0), || pool.with_scratch(17, |s| assert_eq!(s[16], 17)));
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.with_scratch_bounded(usize::MAX, |_| unreachable!())
    }));
    assert!(failure.is_err());
    assert_eq!(pool.borrow_depth(), 0);
    assert_eq!(pool.capacity(), 17);
    observe((0, 1), || {
        assert_eq!(pool.release(), [0; mnemosyne::MAX_POOL_SLOTS])
    });
    let mut v = observe((1, 0), || mnemosyne::aligned_vec![11usize;17]);
    let (_, host) = measure(|| {
        v.ensure_len(4099);
        assert_eq!(&v[..17], &[11; 17]);
        assert!(v[17..].iter().all(|n| *n == 0));
        v[4098] = 37;
        assert_eq!(v.drain(17, 4098).sum::<usize>(), 0);
        v.shrink_to(18);
        assert_eq!(v.capacity(), 18);
        assert_eq!(v[17], 37);
    });
    assert_eq!(host, AllocationDelta::default());
    let address = v.as_ptr().addr();
    std::thread::spawn(move || {
        assert_eq!(v.as_ptr().addr(), address);
        observe((0, 1), || drop(v));
    })
    .join()
    .unwrap_or_else(|e| std::panic::resume_unwind(e));
    assert_eq!(RELEASE.load(SeqCst), address);
}

#[cfg(feature = "bytemuck")]
fn conversion() {
    #[derive(Clone, Copy, bytemuck::Zeroable, Debug, PartialEq)]
    #[repr(C, align(64))]
    struct Line([usize; 8]);
    let x = Line([11; 8]);
    let host = vec![x; 3];
    let before = host.as_ptr();
    let v = AlignedVec::from(host);
    assert_ne!(v.as_ptr(), before);
    assert_eq!(v.as_ptr().addr(), BASE.load(SeqCst));
    let base = v.as_ptr();
    let b: Box<[Line]> = v.into();
    assert_ne!(b.as_ptr(), base);
    assert_eq!(RELEASE.load(SeqCst), base.addr());
    let other = b.as_ptr();
    let v = AlignedVec::from(b);
    assert_ne!(v.as_ptr(), other);
    let bound = v.as_ptr();
    let host = v.into_vec();
    assert_ne!(host.as_ptr(), bound);
    assert_eq!(host, [x; 3]);
    assert_eq!(RELEASE.load(SeqCst), bound.addr());
    #[derive(Clone, Copy, bytemuck::Zeroable)]
    #[repr(align(256))]
    struct Empty;
    observe((0, 0), || {
        let mut v = AlignedVec::<Empty>::zeroed(usize::MAX);
        assert!(v.as_ptr().is_aligned());
        assert_eq!(v.len(), usize::MAX);
        v.shrink_to(3);
        assert_eq!(v.len(), 3);
    });
}

#[cfg(feature = "bytemuck")]
fn extended_alignment() {
    // Two segments, with the final payload byte at the allocation boundary
    // when the base is one segment short of natural alignment.
    #[derive(Clone, Copy, bytemuck::Zeroable)]
    #[repr(C, align(4194304))]
    struct Wide([u8; 4194304]);
    let mut v = observe((1, 0), || AlignedVec::<Wide>::zeroed(1));
    let stride = size_of::<Wide>();
    let padding = align_of::<Wide>() - mnemosyne_core::constants::SEGMENT_ALIGN;
    assert_eq!(SIZE.load(SeqCst), stride + padding);
    assert!(v.as_ptr().is_aligned());
    v[0].0[stride - 1] = 41;
    let first = BASE.load(SeqCst);
    observe((1, 1), || v.ensure_len(2));
    assert_eq!(RELEASE.load(SeqCst), first);
    let second = BASE.load(SeqCst);
    assert_eq!(SIZE.load(SeqCst), 2 * stride + padding);
    assert!(v.as_ptr().is_aligned());
    assert_eq!(v[0].0[stride - 1], 41);
    assert_eq!(v[1].0[stride - 1], 0);
    v[1].0[stride - 1] = 47;
    assert_eq!(v[1].0[stride - 1], 47);
    observe((1, 1), || v.shrink_to(1));
    assert_eq!(RELEASE.load(SeqCst), second);
    assert_eq!(v[0].0[stride - 1], 41);
    observe((0, 1), || drop(v));
    assert_eq!(RELEASE.load(SeqCst), BASE.load(SeqCst));
}
