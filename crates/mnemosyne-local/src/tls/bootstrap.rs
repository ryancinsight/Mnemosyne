//! Re-entrancy guard for lazy `std::thread_local!` bootstrap and teardown.
//!
//! On glibc Linux, initializing a `Drop`-bearing `std::thread_local!` invokes
//! `__cxa_thread_atexit_impl -> calloc`, overflowing the stack under
//! `LD_PRELOAD`. `TLS_INIT_ACTIVE` is a non-`Drop` `Cell<bool>` so nested
//! lookups return `None` and fall back without registering a destructor.

use core::cell::Cell;

std::thread_local! {
    static TLS_INIT_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

struct InitGuard;

impl Drop for InitGuard {
    #[inline(always)]
    fn drop(&mut self) {
        let _ = TLS_INIT_ACTIVE.try_with(|flag| flag.set(false));
    }
}

/// Runs `f` while marking this thread as inside TLS bootstrap.
///
/// Returns `None` on re-entry or after teardown; [`InitGuard`] restores the
/// flag on panic.
#[inline(always)]
pub(crate) fn with_tls_init_guard<R>(f: impl FnOnce() -> R) -> Option<R> {
    let entered = TLS_INIT_ACTIVE
        .try_with(|flag| {
            if flag.get() {
                false
            } else {
                flag.set(true);
                true
            }
        })
        .unwrap_or(false);
    if !entered {
        return None;
    }
    let _guard = InitGuard;
    Some(f())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_alloc::TEST_LOCK;
    use crate::{LocalAllocatorSelector, bin_stats, thread_alloc, thread_free};
    use mnemosyne_backend::MemoryBackendWrapper as Backend;
    use mnemosyne_core::StandardPolicy;

    fn is_tls_initializing() -> bool {
        TLS_INIT_ACTIVE.try_with(Cell::get).unwrap_or(true)
    }

    fn alloc_write_free_64(fill: u8) {
        // SAFETY: 64 is nonzero, 16 is a power of two, and the block is freed
        // once below under the same policy and backend.
        unsafe {
            let ptr = thread_alloc::<StandardPolicy, Backend>(64, 16);
            assert!(!ptr.is_null());
            assert_eq!(ptr.addr() % 16, 0);
            ptr.write_bytes(fill, 64);
            assert_eq!(*ptr.add(63), fill);
            thread_free::<StandardPolicy, Backend>(ptr);
        }
    }

    #[test]
    fn nested_reentry_falls_back_without_initializing_tls_slot() {
        let _lock = TEST_LOCK.acquire();
        std::thread::spawn(|| {
            assert!(!is_tls_initializing());
            assert!(Backend::get_allocator_ptr_raw_for_policy::<StandardPolicy>().is_null());
            let inner = with_tls_init_guard(|| {
                assert!(is_tls_initializing());
                assert!(with_tls_init_guard(|| 1_u8).is_none());
                alloc_write_free_64(0x5A);
                bin_stats::record_alloc_with_size(0, 16);
                bin_stats::record_dealloc(0);
                assert!(Backend::get_allocator_ptr_raw_for_policy::<StandardPolicy>().is_null());
                42_u8
            });
            assert_eq!(inner, Some(42));
            assert!(!is_tls_initializing());
        })
        .join()
        .expect("worker thread panicked");
    }

    #[test]
    fn panic_inside_guard_restores_flag() {
        std::thread::spawn(|| {
            assert!(
                std::panic::catch_unwind(|| {
                    let _ = with_tls_init_guard(|| -> () { panic!("boom") });
                })
                .is_err()
            );
            assert!(!is_tls_initializing());
            assert_eq!(with_tls_init_guard(|| 7_u8), Some(7));
        })
        .join()
        .expect("worker thread panicked");
    }

    #[test]
    fn late_thread_destructor_alloc_free_and_stats_succeed() {
        struct LateAllocOnDrop;
        impl Drop for LateAllocOnDrop {
            fn drop(&mut self) {
                alloc_write_free_64(0x3C);
                bin_stats::record_alloc_with_size(0, 16);
                bin_stats::record_dealloc(0);
                bin_stats::flush_tls_stats();
            }
        }
        std::thread_local! {
            static LATE_DTOR: Cell<Option<LateAllocOnDrop>> = const { Cell::new(None) };
        }
        let _lock = TEST_LOCK.acquire();
        std::thread::spawn(|| {
            // Init `LATE_DTOR` first so LIFO teardown drops allocator and stats first.
            LATE_DTOR.with(|cell| cell.set(Some(LateAllocOnDrop)));
            alloc_write_free_64(0xA5);
            bin_stats::flush_tls_stats();
        })
        .join()
        .expect("late destructor thread panicked");
    }

    #[test]
    fn thread_free_layout_handles_small_fallback_huge_mapping() {
        let _lock = TEST_LOCK.acquire();
        std::thread::spawn(|| {
            let outcome = with_tls_init_guard(|| {
                // SAFETY: `with_tls_init_guard` forces `thread_alloc_layout`
                // through `fallback_large_or_huge`, creating a direct mapping
                // with `block_size == 0` for a small layout (`64, 16`).
                unsafe {
                    let ptr = crate::thread_alloc_layout::<StandardPolicy, Backend>(64, 16);
                    assert!(!ptr.is_null());
                    ptr.write_bytes(0x7E, 64);
                    assert_eq!(*ptr.add(63), 0x7E);
                    crate::thread_free_layout::<StandardPolicy, Backend>(ptr, 64, 16);
                }
            });
            assert!(outcome.is_some());
        })
        .join()
        .expect("fallback thread_free_layout thread panicked");
    }

    #[test]
    fn panic_inside_with_allocator_clears_reentrancy_gate() {
        let _lock = TEST_LOCK.acquire();
        std::thread::spawn(|| {
            let panicked = std::panic::catch_unwind(|| {
                let _ = Backend::with_allocator_for_policy::<StandardPolicy, _>(|_| -> () {
                    panic!("boom");
                });
            });
            assert!(panicked.is_err());
            assert_eq!(
                Backend::with_allocator_for_policy::<StandardPolicy, _>(|_| 42_u8),
                Some(42)
            );
        })
        .join()
        .expect("with_allocator unwind worker panicked");
    }

    #[test]
    fn reentrant_thread_free_defers_to_thread_free_stack() {
        let _lock = TEST_LOCK.acquire();
        std::thread::spawn(|| {
            // SAFETY: two live 64-byte blocks allocated on the same page.
            let (p1, p2) = unsafe {
                let p1 = thread_alloc::<StandardPolicy, Backend>(64, 16);
                let p2 = thread_alloc::<StandardPolicy, Backend>(64, 16);
                assert!(!p1.is_null() && !p2.is_null());
                (p1, p2)
            };
            let class = match mnemosyne_core::route(
                core::alloc::Layout::from_size_align(64, 16).expect("layout"),
            ) {
                mnemosyne_core::Route::Small(sc) => sc.index(),
                _ => panic!("64-byte layout must be small"),
            };
            let outcome = Backend::with_allocator_for_policy::<StandardPolicy, _>(|alloc| {
                let page_ptr = alloc.active_pages[class]
                    .expect("active page for class 64")
                    .as_ptr();
                // SAFETY: `is_allocating` is true and `thread_free` must defer
                // to `thread_free` stack without mutating `alloc_count` or
                // conflicting with this shared borrow of `page_ref`.
                let page_ref = unsafe { &*page_ptr };
                let before = page_ref.alloc_count;
                unsafe { thread_free::<StandardPolicy, Backend>(p1) };
                assert_eq!(page_ref.alloc_count, before);
                assert!(!page_ref.thread_free.is_empty());
            });
            assert!(outcome.is_some());
            // SAFETY: `p2` is still live; freeing it after `with_allocator`
            // keeps accounting consistent.
            unsafe { thread_free::<StandardPolicy, Backend>(p2) };
        })
        .join()
        .expect("reentrant thread_free worker panicked");
    }
}
