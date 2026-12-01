extern crate std;
use super::*;
use core::alloc::Layout;
use core::sync::atomic::{AtomicUsize, Ordering};
use mnemosyne_backend::MemoryBackendWrapper;
use mnemosyne_core::StandardPolicy;
use std::format;

fn test_layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size, align)
        .expect("heap unit test layout must use a nonzero power-of-two alignment")
}

#[derive(Debug)]
struct DropTracker<'a>(&'a AtomicUsize);
impl<'a> Drop for DropTracker<'a> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

std::thread_local! {
    static ZST_DROP_COUNT: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

/// An element whose destructor panics, for checking that a container still
/// returns its block on the unwind path.
///
/// Non-ZST on purpose: a ZST never gets a block, so only a sized payload
/// exercises the free. Containers under test hold exactly one of these — a
/// second panicking destructor would run during the first one's unwind and
/// abort the process rather than fail the test.
#[derive(Debug)]
struct PanicOnDrop(u64);

impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        std::panic!("element {} destructor panics by design", self.0);
    }
}

/// Runs `f`, reporting whether it unwound, with the panic hook silenced so the
/// deliberate panic does not bury the run's real output.
fn catch_expected_panic(f: impl FnOnce()) -> bool {
    let previous = std::panic::take_hook();
    std::panic::set_hook(std::boxed::Box::new(|_| {}));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    std::panic::set_hook(previous);
    outcome.is_err()
}

/// Runs `f`, returning the panic message when it unwinds.
///
/// Same hook silencing as [`catch_expected_panic`], but hands the message
/// back so a test can pin the contract it documents. Unlike `#[should_panic]`,
/// the test keeps its bindings afterwards, so a block allocated before the
/// deliberate panic can still be freed instead of leaking a live block into
/// the backend's process-global pools, where the next test's exact-count
/// assertions would observe it.
fn catch_expected_panic_message(f: impl FnOnce()) -> Option<std::string::String> {
    let previous = std::panic::take_hook();
    std::panic::set_hook(std::boxed::Box::new(|_| {}));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    std::panic::set_hook(previous);
    outcome.err().map(|payload| {
        payload
            .downcast_ref::<std::string::String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).into()))
            .unwrap_or_else(|| std::string::String::from("<non-string panic payload>"))
    })
}

#[derive(Debug)]
struct ZstDrop;

impl Drop for ZstDrop {
    fn drop(&mut self) {
        ZST_DROP_COUNT.with(|c| c.set(c.get() + 1));
    }
}

mod boxed;
mod cell;
mod heap;
mod numa;
mod tiered;
mod traits;
mod vec;
