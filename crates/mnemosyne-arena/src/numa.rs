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

/// Upper bound on the number of NUMA nodes expressible in the kernel
/// `nodemask` argument of `mbind`.
///
/// `mbind` takes `maxnode` as a count of bits; 1024 matches the kernel's
/// `MAX_NUMNODES` for the common `CONFIG_NODES_SHIFT` configurations.
pub const MAX_NUMA_NODES: usize = 1024;

/// `MPOL_MF_STRICT` — fail `mbind` if a page in the range cannot honor the
/// requested memory policy.
pub const MPOL_MF_STRICT: u32 = 1;

/// Returns the OS virtual memory page size in bytes, if reported by the host.
#[cfg(unix)]
#[must_use]
pub fn os_page_size() -> Option<usize> {
    // SAFETY: `_SC_PAGESIZE` is a valid `sysconf` selector with no pointer args.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(page).ok().filter(|&n| n > 0)
}

/// Returns the OS virtual memory page size in bytes, if reported by the host.
#[cfg(windows)]
#[must_use]
pub fn os_page_size() -> Option<usize> {
    use core::mem::MaybeUninit;
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

    let mut info = MaybeUninit::<SYSTEM_INFO>::uninit();
    // SAFETY: `GetSystemInfo` initializes the entire valid, writable `SYSTEM_INFO`.
    let info = unsafe {
        GetSystemInfo(info.as_mut_ptr());
        info.assume_init()
    };
    usize::try_from(info.dwPageSize).ok().filter(|&n| n > 0)
}

/// Returns the OS virtual memory page size in bytes, if reported by the host.
#[cfg(not(any(unix, windows)))]
#[must_use]
pub fn os_page_size() -> Option<usize> {
    None
}

/// `MPOL_BIND` memory-policy mode constant on Linux.
#[cfg(all(target_os = "linux", not(miri)))]
pub const MPOL_BIND: core::ffi::c_ulong = 2;
/// `MPOL_INTERLEAVE` memory-policy mode constant on Linux.
#[cfg(all(target_os = "linux", not(miri)))]
pub const MPOL_INTERLEAVE: core::ffi::c_ulong = 3;
#[cfg(all(target_os = "linux", not(miri)))]
const NODEMASK_BITS: usize = core::mem::size_of::<core::ffi::c_ulong>() * 8;
#[cfg(all(target_os = "linux", not(miri)))]
type Nodemask = [core::ffi::c_ulong; MAX_NUMA_NODES.div_ceil(NODEMASK_BITS)];

#[cfg(all(target_os = "linux", not(miri)))]
#[inline]
fn set_nodemask_bit(nodemask: &mut Nodemask, node: NumaNodeId) -> bool {
    let Ok(idx) = usize::try_from(node.get()) else {
        return false;
    };
    if idx >= MAX_NUMA_NODES {
        return false;
    }
    nodemask[idx / NODEMASK_BITS] |= core::ffi::c_ulong::from(1u8) << (idx % NODEMASK_BITS);
    true
}

#[cfg(all(target_os = "linux", not(miri)))]
unsafe fn invoke_mbind(
    ptr: *mut u8,
    len: usize,
    policy: core::ffi::c_ulong,
    nodemask: &Nodemask,
    flags: u32,
) -> Result<(), i32> {
    // Reached through `syscall`, not a bare `extern "C" { fn mbind }`:
    // glibc exports no `mbind` symbol -- it lives in libnuma -- so declaring
    // it directly links only where `-lnuma` happens to be on the line, and
    // fails with `undefined symbol: mbind` everywhere else.
    // Linux `mbind(2)` interprets `maxnode` as highest node id + 1
    // (`get_nodes` inspects `maxnode - 1` bits), so `MAX_NUMA_NODES + 1`
    // covers bits `0..=1023` while still reading `BITS_TO_LONGS(1024)` words.
    // SAFETY: `ptr` addresses a live OS/heap allocation of `len` bytes
    // (caller contract); `nodemask` lives on the stack for the duration of
    // the syscall and spans all `MAX_NUMA_NODES` bits; the kernel only
    // attaches a memory policy and does not dereference `ptr` through this API.
    let result = unsafe {
        libc::syscall(
            libc::SYS_mbind,
            ptr,
            len,
            policy,
            nodemask.as_ptr(),
            MAX_NUMA_NODES + 1,
            flags,
        )
    };
    if result < 0 {
        // SAFETY: `__errno_location` returns a valid thread-local pointer
        // for the calling thread on Linux.
        let errno = unsafe { *libc::__errno_location() };
        return Err(errno);
    }
    Ok(())
}

/// Binds `[ptr, ptr + len)` to a single NUMA `node` via `mbind(MPOL_BIND)`.
///
/// Rejects node ids `>= MAX_NUMA_NODES` with `Err(libc::EINVAL)` before
/// issuing the syscall.
///
/// # Errors
///
/// Returns `Err(libc::EINVAL)` if `node` cannot fit in [`MAX_NUMA_NODES`], or
/// the kernel `errno` if `mbind` fails.
///
/// # Safety
///
/// `ptr` must address a live allocation of at least `len` bytes that remains
/// valid for the duration of the call, and `[ptr, ptr + len)` must not be
/// accessed concurrently while the policy is being attached.
#[cfg(all(target_os = "linux", not(miri)))]
#[inline]
pub unsafe fn mbind_single_node(
    ptr: *mut u8,
    len: usize,
    node: NumaNodeId,
    flags: u32,
) -> Result<(), i32> {
    let mut nodemask: Nodemask = [0; MAX_NUMA_NODES.div_ceil(NODEMASK_BITS)];
    if !set_nodemask_bit(&mut nodemask, node) {
        return Err(libc::EINVAL);
    }
    // SAFETY: caller upholds `ptr`/`len` validity and exclusive access.
    unsafe { invoke_mbind(ptr, len, MPOL_BIND, &nodemask, flags) }
}

/// Miri stub for [`mbind_single_node`] on Linux.
///
/// # Errors
///
/// Always returns `Err(libc::ENOSYS)` because Miri cannot invoke `SYS_mbind`.
///
/// # Safety
///
/// Same contract as the non-Miri Linux implementation: `ptr` must address a
/// live allocation of at least `len` bytes with no concurrent access.
#[cfg(all(target_os = "linux", miri))]
#[inline]
pub unsafe fn mbind_single_node(
    _ptr: *mut u8,
    _len: usize,
    _node: NumaNodeId,
    _flags: u32,
) -> Result<(), i32> {
    Err(libc::ENOSYS)
}

/// Applies `mbind(MPOL_INTERLEAVE)` across all in-range `nodes` on `[ptr, ptr + len)`.
///
/// Out-of-range node ids (`>= MAX_NUMA_NODES`) are ignored when building the
/// kernel nodemask.
///
/// # Errors
///
/// Returns `Err(libc::EINVAL)` if `nodes` contains no in-range node id, or the
/// kernel `errno` if `mbind` fails.
///
/// # Safety
///
/// `ptr` must address a live allocation of at least `len` bytes that remains
/// valid for the duration of the call, and `[ptr, ptr + len)` must not be
/// accessed concurrently while the policy is being attached.
#[cfg(all(target_os = "linux", not(miri)))]
#[inline]
pub unsafe fn mbind_interleave(
    ptr: *mut u8,
    len: usize,
    nodes: impl IntoIterator<Item = NumaNodeId>,
) -> Result<(), i32> {
    let mut nodemask: Nodemask = [0; MAX_NUMA_NODES.div_ceil(NODEMASK_BITS)];
    let mut any = false;
    for node in nodes {
        any |= set_nodemask_bit(&mut nodemask, node);
    }
    if !any {
        return Err(libc::EINVAL);
    }
    // SAFETY: caller upholds `ptr`/`len` validity and exclusive access.
    unsafe { invoke_mbind(ptr, len, MPOL_INTERLEAVE, &nodemask, 0) }
}

/// Miri stub for [`mbind_interleave`] on Linux.
///
/// # Errors
///
/// Always returns `Err(libc::ENOSYS)` because Miri cannot invoke `SYS_mbind`.
///
/// # Safety
///
/// Same contract as the non-Miri Linux implementation: `ptr` must address a
/// live allocation of at least `len` bytes with no concurrent access.
#[cfg(all(target_os = "linux", miri))]
#[inline]
pub unsafe fn mbind_interleave(
    _ptr: *mut u8,
    _len: usize,
    _nodes: impl IntoIterator<Item = NumaNodeId>,
) -> Result<(), i32> {
    Err(libc::ENOSYS)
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
    // Best-effort hint: ignore kernel rejection and keep the valid mapping.
    // SAFETY: caller upholds `ptr`/`len` validity and exclusive access.
    let _ = unsafe { mbind_single_node(ptr, len, numa_node, 0) };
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

/// Queries the active Linux memory policy mode for the page containing `ptr`.
///
/// # Errors
///
/// Returns the kernel `errno` if `get_mempolicy(MPOL_F_ADDR)` fails, or
/// `libc::EINVAL` if the returned mode is negative.
///
/// # Safety
///
/// `ptr` must point to a mapped virtual address valid for the duration of the
/// syscall.
#[cfg(all(target_os = "linux", not(miri)))]
pub unsafe fn query_page_policy(ptr: *const u8) -> Result<core::ffi::c_ulong, i32> {
    const MPOL_F_ADDR: core::ffi::c_ulong = 1 << 1;
    let mut mode: core::ffi::c_int = 0;
    // SAFETY: `mode` is initialized and writable for the syscall; `MPOL_F_ADDR`
    // queries the policy at `ptr` without writing `nodemask` (`null`, len 0).
    let res = unsafe {
        libc::syscall(
            libc::SYS_get_mempolicy,
            &raw mut mode,
            core::ptr::null_mut::<core::ffi::c_ulong>(),
            0usize,
            ptr,
            MPOL_F_ADDR,
        )
    };
    if res < 0 {
        // SAFETY: `__errno_location` returns the calling thread's errno slot.
        return Err(unsafe { *libc::__errno_location() });
    }
    core::ffi::c_ulong::try_from(mode).map_err(|_| libc::EINVAL)
}

#[cfg(all(test, target_os = "linux", not(miri)))]
mod tests {
    use super::{MAX_NUMA_NODES, NODEMASK_BITS, Nodemask, mbind_single_node, set_nodemask_bit};
    use themis::NumaNodeId;

    #[test]
    fn nodemask_supports_nodes_beyond_64_and_rejects_out_of_range() {
        let mut mask: Nodemask = [0; MAX_NUMA_NODES.div_ceil(NODEMASK_BITS)];
        assert!(set_nodemask_bit(&mut mask, NumaNodeId::new(0)));
        assert!(set_nodemask_bit(&mut mask, NumaNodeId::new(65)));
        let out_of_range = u32::try_from(MAX_NUMA_NODES).expect("MAX_NUMA_NODES fits in u32");
        assert!(!set_nodemask_bit(&mut mask, NumaNodeId::new(out_of_range)));

        let word = 65 / NODEMASK_BITS;
        let bit = core::ffi::c_ulong::from(1u8) << (65 % NODEMASK_BITS);
        assert_ne!(mask[word] & bit, 0);

        // SAFETY: out-of-range node is rejected before any syscall is issued.
        let err =
            unsafe { mbind_single_node(core::ptr::null_mut(), 0, NumaNodeId::new(u32::MAX), 0) };
        assert_eq!(err, Err(libc::EINVAL));
    }
}
