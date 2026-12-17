//! NUMA querying utilities backed by Themis placement law.

use themis::NumaNodeId;

/// Returns the NUMA node of the calling thread from thread-local cache.
#[inline]
pub fn current_numa_node() -> NumaNodeId {
    themis::current_numa_node()
}

/// Forces a refresh of the cached NUMA node from the OS and returns it.
#[inline]
pub fn refresh_numa_node() -> NumaNodeId {
    themis::refresh_current_numa_node()
}

/// Binds a freshly `mmap`-allocated segment to the given NUMA node via
/// `mbind(MPOL_BIND)`.
///
/// On Linux ≥ 2.6.7, `mbind` enforces first-touch NUMA locality without
/// relying on the process's default memory policy. It is a best-effort hint:
/// failures (unsupported kernel, no `CAP_SYS_NICE` in restricted environments,
/// non-NUMA machines) are silently ignored — the mapping stays valid and the
/// kernel falls back to its own placement.
///
/// Call this immediately after a successful `B::allocate` for a new segment,
/// before the segment is published to any thread, so the call races nothing.
///
/// # Safety
///
/// `ptr` must point to an OS mapping of at least `len` bytes and `numa_node`
/// must be a valid node reported by the kernel.  The page range `[ptr, ptr +
/// len)` must not be concurrently accessed while `mbind` is executing (it is
/// safe to call before the segment is published).
#[cfg(all(target_os = "linux", not(miri)))]
#[inline]
pub unsafe fn bind_segment_to_numa_node(ptr: *mut u8, len: usize, numa_node: NumaNodeId) {
    use core::ffi::c_int;
    use core::ffi::c_ulong;

    // `MPOL_BIND = 2` — allocate only on nodes in the nodemask.
    const MPOL_BIND: c_int = 2;

    let nodemask: c_ulong = (1u64 as c_ulong).wrapping_shl(numa_node.get());
    // `maxnode = 64` covers the 64-bit nodemask above.
    // SAFETY: `ptr` addresses a live OS mapping of `len` bytes (caller
    // contract); `nodemask` is a stack variable whose address is valid for
    // the duration of the syscall; no concurrent access to the range.
    // Reached through `syscall`, not a bare `extern "C" { fn mbind }`:
    // glibc exports no `mbind` symbol -- it lives in libnuma -- so declaring
    // it directly links only where `-lnuma` happens to be on the line, and
    // fails with `undefined symbol: mbind` everywhere else.
    // `mnemosyne-heap` binds the same policy through `libc::syscall`; this
    // matches it rather than adding a C library dependency for one syscall.
    let _ = unsafe {
        libc::syscall(
            libc::SYS_mbind,
            ptr,
            len,
            MPOL_BIND,
            core::ptr::from_ref(&nodemask),
            64_usize,
            0_i32,
        )
    };
}

/// No-op on non-Linux or Miri: the caller can call this unconditionally.
///
/// # Safety
///
/// This body does nothing, but the contract matches the Linux definition so a
/// caller compiles against one signature on every target: `ptr` must point to
/// an OS mapping of at least `len` bytes, `numa_node` must be a valid node
/// reported by the kernel, and the range `[ptr, ptr + len)` must not be
/// concurrently accessed during the call. Holding to it here keeps a caller
/// portable to a target where the call is not a no-op.
#[cfg(not(all(target_os = "linux", not(miri))))]
#[inline]
pub unsafe fn bind_segment_to_numa_node(_ptr: *mut u8, _len: usize, _numa_node: NumaNodeId) {}
