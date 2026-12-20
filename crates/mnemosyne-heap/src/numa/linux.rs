//! Linux NUMA primitives: `mbind`-based node binding and interleave
//! allocation using the kernel memory-policy syscalls.

use super::{FIRST_TOUCH_STRIDE, NumaError};
use core::alloc::Layout;
use core::ptr::NonNull;
use mnemosyne_arena::numa::{
    MAX_NUMA_NODES, MPOL_MF_STRICT, mbind_interleave, mbind_single_node, os_page_size,
};
use themis::NumaNodeId;

/// Binds an existing page-aligned allocation to a NUMA node via `mbind(MPOL_BIND)`.
///
/// Linux `mbind(2)` requires `ptr` to be aligned to the OS page size (it
/// returns `EINVAL` rather than rounding `ptr` down) and rounds `size` up to a
/// page multiple. Callers must pass a page-aligned `ptr` and ideally a
/// page-multiple `size` so neighboring bytes on the final page are not rebound.
///
/// # Safety
///
/// `ptr` must be a valid allocation of at least `size` bytes that remains
/// live for the duration of the call, and `[ptr, ptr + size)` must not be
/// accessed concurrently while the policy is being attached.
///
/// # Errors
///
/// Returns [`NumaError::InvalidNode`] when `node` is `>= MAX_NUMA_NODES`,
/// [`NumaError::Unaligned`] when `ptr` is not aligned to the OS page size, or
/// [`NumaError::Syscall`] when the kernel rejects `mbind`.
pub unsafe fn bind_to_node(ptr: *mut u8, size: usize, node: NumaNodeId) -> Result<(), NumaError> {
    if usize::try_from(node.get())
        .ok()
        .is_none_or(|idx| idx >= MAX_NUMA_NODES)
    {
        return Err(NumaError::InvalidNode { node });
    }
    let page_size = os_page_size().unwrap_or(FIRST_TOUCH_STRIDE);
    if !ptr.addr().is_multiple_of(page_size) {
        return Err(NumaError::Unaligned {
            addr: ptr.addr(),
            page_size,
        });
    }
    // SAFETY: caller upholds `ptr`/`size` validity and no concurrent access;
    // `MPOL_MF_STRICT` turns an unhonorable range into an `EIO` rather than a
    // silent partial policy.
    unsafe { mbind_single_node(ptr, size, node, MPOL_MF_STRICT) }
        .map_err(|errno| NumaError::Syscall { errno, op: "mbind" })
}

/// Allocates memory interleaved across the topology's NUMA nodes.
///
/// A standard allocation followed by a best-effort `mbind(MPOL_INTERLEAVE)`
/// over every node the topology reports, so the kernel distributes the pages
/// round-robin as they are faulted. The returned pointer must be released
/// with `std_alloc::alloc::dealloc`.
///
/// # Errors
///
/// Returns [`NumaError::Allocation`] when the host allocation itself fails.
/// The interleave policy call is best-effort and never turns a successful
/// allocation into an error.
pub fn allocate_interleaved(layout: Layout) -> Result<NonNull<u8>, NumaError> {
    // SAFETY: `Layout` is a valid allocation layout by construction
    // (nonzero size, power-of-two alignment); `alloc` returns null on
    // failure, which is checked below.
    let ptr = unsafe { std_alloc::alloc::alloc(layout) };
    let Some(non_null) = NonNull::new(ptr) else {
        return Err(NumaError::Allocation {
            requested_bytes: layout.size(),
        });
    };

    if let Some(topology) = themis::CpuTopology::detect() {
        // Best-effort: an unhonorable interleave policy leaves a usable allocation.
        // SAFETY: `ptr` is a live, exclusively owned allocation of `layout.size()` bytes.
        let _ = unsafe {
            mbind_interleave(
                ptr,
                layout.size(),
                topology.numa_nodes().iter().map(|node| node.id),
            )
        };
    }

    Ok(non_null)
}
