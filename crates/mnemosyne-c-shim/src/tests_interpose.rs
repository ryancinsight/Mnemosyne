extern crate std;

use super::*;
#[cfg(target_os = "linux")]
use crate::errno::get_errno;
use crate::errno::os_page_size;
#[cfg(target_os = "linux")]
use crate::tests::OVER_CEILING_ALIGN;
use crate::tests::SHIM_LOCK;
use core::alloc::Layout;

#[cfg(target_os = "linux")]
fn clear_errno() {
    crate::errno::set_errno(0);
}

#[test]
fn memalign_valloc_pvalloc_and_sized_frees_work() {
    let _guard = SHIM_LOCK.lock().expect("shim test lock poisoned");
    let page = os_page_size();
    // SAFETY: `128` is a valid power-of-two alignment.
    let mem_ptr = unsafe { memalign(128, 37) };
    assert!(!mem_ptr.is_null());
    assert_eq!(mem_ptr.addr() % 128, 0);
    // SAFETY: `mem_ptr` is live from `memalign(128, 37)` and freed once.
    unsafe { free_aligned_sized(mem_ptr, 128, 37) };

    // SAFETY: exercising `valloc` with a non-zero byte count.
    let valloc_ptr = unsafe { valloc(17) };
    assert!(!valloc_ptr.is_null());
    assert_eq!(valloc_ptr.addr() % page, 0);
    // SAFETY: `valloc_ptr` is live from `valloc(17)` and freed once.
    unsafe { free_sized(valloc_ptr, 17) };

    // SAFETY: exercising `pvalloc` with a non-zero byte count.
    let pvalloc_ptr = unsafe { pvalloc(17) };
    assert!(!pvalloc_ptr.is_null());
    assert_eq!(pvalloc_ptr.addr() % page, 0);
    // SAFETY: `pvalloc_ptr` is a live allocation from `pvalloc(17)`.
    assert!(unsafe { malloc_usable_size(pvalloc_ptr) } >= page);
    // SAFETY: `pvalloc_ptr` is live and freed once.
    unsafe { free(pvalloc_ptr) };

    #[cfg(target_os = "linux")]
    clear_errno();
    // SAFETY: overflowing page-round request returns null with `ENOMEM`.
    assert!(unsafe { pvalloc(core::hint::black_box(usize::MAX)) }.is_null());
    #[cfg(target_os = "linux")]
    assert_eq!(get_errno(), ENOMEM);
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
fn errno_matches_posix_and_glibc_on_failures() {
    let _guard = SHIM_LOCK.lock().expect("shim test lock poisoned");

    clear_errno();
    // SAFETY: impossible size fails cleanly with null and `ENOMEM`.
    assert!(unsafe { malloc(core::hint::black_box(usize::MAX)) }.is_null());
    assert_eq!(get_errno(), ENOMEM);

    clear_errno();
    // SAFETY: overflowing multiplication fails cleanly with null and `ENOMEM`.
    assert!(unsafe { calloc(core::hint::black_box(usize::MAX), 2) }.is_null());
    assert_eq!(get_errno(), ENOMEM);

    clear_errno();
    // SAFETY: non-power-of-two alignment fails cleanly with null and `EINVAL`.
    assert!(unsafe { aligned_alloc(core::hint::black_box(48), 96) }.is_null());
    assert_eq!(get_errno(), EINVAL);

    clear_errno();
    // SAFETY: alignment above the 2 MiB ceiling fails with null and `ENOMEM`.
    assert!(unsafe { aligned_alloc(OVER_CEILING_ALIGN, OVER_CEILING_ALIGN) }.is_null());
    assert_eq!(get_errno(), ENOMEM);

    clear_errno();
    let mut out: *mut c_void = core::ptr::null_mut();
    // SAFETY: `out` is a valid writable slot; invalid alignment returns `EINVAL`.
    assert_eq!(unsafe { posix_memalign(&mut out, 48, 64) }, EINVAL);
    assert_eq!(get_errno(), 0, "posix_memalign must not modify errno");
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

#[cfg(target_os = "linux")]
#[test]
fn posix_memalign_and_free_preserve_errno() {
    let _guard = SHIM_LOCK.lock().expect("shim test lock poisoned");
    let sentinel = libc::ENOENT;

    crate::errno::set_errno(sentinel);
    let mut small: *mut c_void = core::ptr::null_mut();
    // SAFETY: `small` is writable and alignment 64 is a valid power of two.
    assert_eq!(unsafe { posix_memalign(&mut small, 64, 64) }, 0);
    assert!(!small.is_null());
    assert_eq!(
        get_errno(),
        sentinel,
        "posix_memalign success changed errno"
    );

    crate::errno::set_errno(sentinel);
    // SAFETY: `small` is live from `posix_memalign` above and freed once.
    unsafe { free(small) };
    assert_eq!(get_errno(), sentinel, "free(small) changed errno");

    crate::errno::set_errno(sentinel);
    let mut fail_out: *mut c_void = core::ptr::null_mut();
    // SAFETY: `fail_out` is writable; impossible size must return `ENOMEM` without touching errno.
    assert_eq!(
        unsafe { posix_memalign(&mut fail_out, 64, core::hint::black_box(usize::MAX)) },
        ENOMEM
    );
    assert_eq!(get_errno(), sentinel, "posix_memalign ENOMEM changed errno");

    #[cfg(not(miri))]
    {
        crate::errno::set_errno(sentinel);
        let mut huge: *mut c_void = core::ptr::null_mut();
        // SAFETY: `huge` is writable; 4 MiB triggers a cold huge mapping syscall path.
        assert_eq!(unsafe { posix_memalign(&mut huge, 64, 4 * 1024 * 1024) }, 0);
        assert!(!huge.is_null());
        assert_eq!(get_errno(), sentinel, "posix_memalign(4 MiB) changed errno");

        crate::errno::set_errno(sentinel);
        // SAFETY: `huge` is live from `posix_memalign` above and freed once.
        unsafe { free(huge) };
        assert_eq!(get_errno(), sentinel, "free(4 MiB) changed errno");
    }
}

#[test]
fn realloc_shrinks_large_allocation_below_half_size() {
    let _guard = SHIM_LOCK.lock().expect("shim test lock poisoned");
    // SAFETY: valid non-zero allocation.
    let big = unsafe { malloc(1024 * 1024) };
    assert!(!big.is_null());
    // SAFETY: `big` is live; write pattern verified after shrink.
    unsafe { core::ptr::write_bytes(big.cast::<u8>(), 0x5A, 64) };
    let old_usable = unsafe { malloc_usable_size(big) };
    // SAFETY: shrinking live pointer to 64 bytes (< old_usable / 2).
    let shrunk = unsafe { realloc(big, 64) };
    assert!(!shrunk.is_null());
    let new_usable = unsafe { malloc_usable_size(shrunk) };
    assert!(
        new_usable < old_usable,
        "expected shrink to release oversized mapping: {new_usable} < {old_usable}"
    );
    let bytes = unsafe { core::slice::from_raw_parts(shrunk.cast::<u8>(), 64) };
    assert!(bytes.iter().all(|&b| b == 0x5A));
    unsafe { free(shrunk) };
}
