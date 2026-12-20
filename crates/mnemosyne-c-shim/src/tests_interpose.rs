extern crate std;

use super::*;
use crate::tests::SHIM_LOCK;
use core::alloc::Layout;

#[cfg(target_os = "linux")]
fn get_errno() -> i32 {
    // SAFETY: `__errno_location` returns the calling thread's errno slot.
    unsafe { *libc::__errno_location() }
}

#[cfg(target_os = "linux")]
fn clear_errno() {
    crate::errno::set_errno(0);
}

#[test]
fn sized_frees_release_allocated_blocks() {
    let _guard = SHIM_LOCK.lock().expect("shim test lock poisoned");
    // SAFETY: exercising `malloc` and `free_sized` with matching size.
    let ptr = unsafe { malloc(37) };
    assert!(!ptr.is_null());
    // SAFETY: `ptr` is live from `malloc(37)` and freed once with the same size.
    unsafe { free_sized(ptr, 37) };

    // SAFETY: `128` is a valid power-of-two alignment and multiple of size.
    let aligned = unsafe { aligned_alloc(128, 128) };
    assert!(!aligned.is_null());
    assert_eq!(aligned.addr() % 128, 0);
    // SAFETY: `aligned` is live from `aligned_alloc(128, 128)` and freed once.
    unsafe { free_aligned_sized(aligned, 128, 128) };
}

#[test]
fn reallocarray_handles_grow_shrink_zero_and_overflow() {
    let _guard = SHIM_LOCK.lock().expect("shim test lock poisoned");
    // SAFETY: `reallocarray(NULL, 8, 4)` allocates 32 bytes.
    let p = unsafe { reallocarray(core::ptr::null_mut(), 8, 4) }.cast::<u8>();
    assert!(!p.is_null());
    // SAFETY: `p` is valid for writes of at least 32 bytes.
    unsafe { p.write(0x7e) };

    #[cfg(target_os = "linux")]
    clear_errno();
    // SAFETY: overflow must fail cleanly and leave `p` live and untouched.
    let overflow =
        unsafe { reallocarray(p.cast::<c_void>(), core::hint::black_box(usize::MAX), 2) };
    assert!(overflow.is_null());
    #[cfg(target_os = "linux")]
    assert_eq!(get_errno(), ENOMEM);
    // SAFETY: `p` remained live after the failed overflow request.
    assert_eq!(unsafe { p.read() }, 0x7e, "original block stays intact");

    // SAFETY: `p` is live and grown to 2048 bytes.
    let grown = unsafe { reallocarray(p.cast::<c_void>(), 256, 8) }.cast::<u8>();
    assert!(!grown.is_null());
    // SAFETY: byte 0 was preserved across the grow.
    assert_eq!(unsafe { grown.read() }, 0x7e);

    // SAFETY: `grown` is live and shrunk to 16 bytes.
    let shrunk = unsafe { reallocarray(grown.cast::<c_void>(), 4, 4) }.cast::<u8>();
    assert!(!shrunk.is_null());
    // SAFETY: byte 0 was preserved across the shrink.
    assert_eq!(unsafe { shrunk.read() }, 0x7e);

    // SAFETY: zero element count frees `shrunk` and returns null.
    assert!(unsafe { reallocarray(shrunk.cast::<c_void>(), 0, 8) }.is_null());
}

#[cfg(target_os = "linux")]
#[test]
fn core_errno_matches_posix_on_failures() {
    let _guard = SHIM_LOCK.lock().expect("shim test lock poisoned");

    clear_errno();
    // SAFETY: impossible size fails cleanly with null and `ENOMEM`.
    assert!(unsafe { malloc(core::hint::black_box(usize::MAX)) }.is_null());
    assert_eq!(get_errno(), ENOMEM);

    clear_errno();
    // SAFETY: overflowing multiplication fails cleanly with null and `ENOMEM`.
    assert!(unsafe { calloc(core::hint::black_box(usize::MAX), 2) }.is_null());
    assert_eq!(get_errno(), ENOMEM);
}

#[test]
fn foreign_pointer_is_ignored_by_free_usable_size_and_rejected_by_realloc() {
    let _guard = SHIM_LOCK.lock().expect("shim test lock poisoned");
    let layout = Layout::new::<u64>();
    // SAFETY: genuine non-Mnemosyne allocation from the Rust global allocator.
    let foreign = unsafe { std::alloc::alloc(layout) };
    assert!(!foreign.is_null());
    // SAFETY: `foreign` is valid for a `u64` write.
    unsafe { foreign.cast::<u64>().write(0xdead_beef_cafe_babe) };

    // SAFETY: ADR 0012 ownership guard rejects unregistered pointers safely.
    assert_eq!(unsafe { malloc_usable_size(foreign.cast::<c_void>()) }, 0);
    #[cfg(target_os = "linux")]
    clear_errno();
    // SAFETY: ADR 0012 ownership guard returns null + `EINVAL` for foreign ptrs.
    assert!(unsafe { realloc(foreign.cast::<c_void>(), 32) }.is_null());
    #[cfg(target_os = "linux")]
    assert_eq!(get_errno(), EINVAL);
    // SAFETY: ADR 0012 ownership guard ignores unregistered pointers in `free`.
    unsafe { free(foreign.cast::<c_void>()) };

    assert_eq!(
        // SAFETY: `foreign` was never touched or freed by the shim.
        unsafe { foreign.cast::<u64>().read() },
        0xdead_beef_cafe_babe,
        "foreign allocation must remain untouched"
    );
    // SAFETY: release via the allocator that created it.
    unsafe { std::alloc::dealloc(foreign, layout) };
}
