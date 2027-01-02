//! Isolate process-wide allocator hooks in one test binary.
use mnemosyne::Shared;
use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static FREES: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);
static END: AtomicUsize = AtomicUsize::new(0);
static RELEASED: AtomicUsize = AtomicUsize::new(0);
static DROPS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn allocated(p: *mut c_void, size: usize) {
    BASE.store(p.addr(), SeqCst);
    END.store(p.addr().wrapping_add(size), SeqCst);
    ALLOCS.fetch_add(1, SeqCst);
}
unsafe extern "C" fn freed(p: *mut c_void, _: usize) {
    RELEASED.store(p.addr(), SeqCst);
    FREES.fetch_add(1, SeqCst);
}
struct Hooks;
impl Drop for Hooks {
    fn drop(&mut self) {
        mnemosyne::register_alloc_hook(None);
        mnemosyne::register_free_hook(None);
    }
}
#[repr(align(256))]
struct Task(usize);
impl Drop for Task {
    fn drop(&mut self) {
        DROPS.fetch_add(self.0, SeqCst);
    }
}
#[cfg(panic = "unwind")]
struct Panicking;
#[cfg(panic = "unwind")]
impl Drop for Panicking {
    fn drop(&mut self) {
        panic!("payload destructor");
    }
}

#[test]
fn provider_owns_count_and_payload_through_last_release() {
    let _trace = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .without_time()
            .with_test_writer()
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .finish(),
    );
    let _hooks = tracing::info_span!("arrange").in_scope(|| {
        mnemosyne::register_alloc_hook(Some(allocated));
        mnemosyne::register_free_hook(Some(freed));
        Hooks
    });
    let owner = tracing::info_span!("act", payload = "aligned").in_scope(|| Shared::new(Task(37)));
    let addr = std::ptr::from_ref(&*owner).addr();
    let other = owner.clone();
    tracing::info_span!("assert").in_scope(|| {
        assert_eq!(size_of_val(&owner), size_of::<usize>());
        assert_eq!(ALLOCS.load(SeqCst), 1);
        assert_eq!(addr % align_of::<Task>(), 0);
        assert!(BASE.load(SeqCst) <= addr && addr + size_of::<Task>() <= END.load(SeqCst));
        assert!(std::ptr::eq(&*owner, &*other));
        drop(owner);
        assert_eq!(DROPS.load(SeqCst), 0);
        assert_eq!(FREES.load(SeqCst), 0);
    });
    std::thread::spawn(move || {
        assert_eq!(other.0, 37);
        drop(other)
    })
    .join()
    .expect("reader thread must release the final owner");
    tracing::info_span!("assert", payload = "remote").in_scope(|| {
        assert_eq!(DROPS.load(SeqCst), 37);
        assert_eq!(FREES.load(SeqCst), 1);
        assert_eq!(RELEASED.load(SeqCst), BASE.load(SeqCst));
    });
    tracing::info_span!("act", payload = "racing").in_scope(|| {
        let first = Shared::new(Task(19));
        let second = first.clone();
        let reader = std::thread::spawn(move || {
            let third = second.clone();
            drop(second);
            assert_eq!(third.0, 19);
        });
        drop(first);
        reader.join().expect("concurrent release");
        assert_eq!(DROPS.load(SeqCst), 56);
        assert_eq!(ALLOCS.load(SeqCst), 2);
        assert_eq!(FREES.load(SeqCst), 2);
        assert_eq!(RELEASED.load(SeqCst), BASE.load(SeqCst));
    });
    #[cfg(panic = "unwind")]
    tracing::info_span!("act", payload = "panicking_zst").in_scope(|| {
        let value = Shared::new(Panicking);
        let panic = std::panic::catch_unwind(|| drop(value)).expect_err("destructor must unwind");
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"payload destructor"));
        assert_eq!(ALLOCS.load(SeqCst), 3);
        assert_eq!(FREES.load(SeqCst), 3);
        assert_eq!(RELEASED.load(SeqCst), BASE.load(SeqCst));
    });
    #[cfg(panic = "unwind")]
    tracing::info_span!("act", payload = "extended_unwind").in_scope(|| {
        #[repr(align(4194304))]
        struct Extended(Panicking);
        // Rust may align even zero-sized by-value temporaries on the
        // constructor stack. Only a pointer crosses the thread boundary.
        let owner = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(|| Shared::new(Extended(Panicking)))
            .expect("aligned constructor thread")
            .join()
            .expect("construction");
        let last = owner.clone();
        drop(owner);
        let panic = std::thread::spawn(move || drop(last))
            .join()
            .expect_err("remote destructor unwinds");
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"payload destructor"));
        assert_eq!(ALLOCS.load(SeqCst), 4);
        assert_eq!(FREES.load(SeqCst), 4);
        assert_eq!(RELEASED.load(SeqCst), BASE.load(SeqCst));
    });
}
