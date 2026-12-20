//! Linux NUMA primitives: `mbind`-based node binding and interleave
//! allocation using the kernel memory-policy syscalls.

use super::{FIRST_TOUCH_STRIDE, NumaBuffer, NumaError};
use core::alloc::Layout;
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

/// Allocates page-granular memory interleaved across the topology's NUMA nodes.
///
/// Maps page-aligned memory via `DefaultBackend` and applies
/// `mbind(MPOL_INTERLEAVE)` over every reported node (falling back to node zero
/// when topology detection reports no nodes). The returned [`NumaBuffer`]
/// unmaps the backing range automatically on drop.
///
/// # Errors
///
/// Returns [`NumaError::Allocation`] when the backing mapping fails or
/// [`NumaError::Syscall`] when the kernel rejects `mbind(MPOL_INTERLEAVE)`.
pub fn allocate_interleaved(layout: Layout) -> Result<NumaBuffer, NumaError> {
    let (buf, aligned_len) = NumaBuffer::allocate_page_granular(layout)?;
    let detected = themis::CpuTopology::detect();
    let res = match detected.as_ref().map(|t| t.numa_nodes()) {
        Some(nodes) if !nodes.is_empty() => {
            // SAFETY: `buf` owns an unfaulted page-aligned mapping of `aligned_len` bytes.
            unsafe { mbind_interleave(buf.as_ptr(), aligned_len, nodes.iter().map(|n| n.id)) }
        }
        _ => {
            // SAFETY: as above; fall back to node 0 when topology reports no nodes.
            unsafe { mbind_interleave(buf.as_ptr(), aligned_len, [NumaNodeId::ZERO]) }
        }
    };
    res.map_err(|errno| NumaError::Syscall { errno, op: "mbind" })?;
    Ok(buf)
}
