//! Linux NUMA primitives: `mbind`-based node binding and interleave
//! allocation using the kernel memory-policy syscalls.

use super::NumaError;
use core::alloc::Layout;
use core::ptr::NonNull;
use mnemosyne_arena::numa::{MAX_NUMA_NODES, MPOL_MF_STRICT, mbind_interleave, mbind_single_node};
use themis::NumaNodeId;

/// Binds an existing allocation to a NUMA node via `mbind(MPOL_BIND)`.
///
/// The kernel rounds the range to page boundaries, so the effective range
/// may extend slightly beyond `ptr..ptr + size`; callers that require exact
/// page semantics should pass page-aligned pointers and page-multiple sizes.
///
/// # Safety
///
/// `ptr` must be a valid allocation of at least `size` bytes that remains
/// live for the duration of the call, and `[ptr, ptr + size)` must not be
/// accessed concurrently while the policy is being attached. The memory is not
/// dereferenced — the kernel only sets a memory policy on the range — but
/// binding a range that is not the caller's own allocation would silently
/// attach a policy to foreign pages.
///
/// # Errors
///
/// Returns [`NumaError::InvalidNode`] when `node` is `>= MAX_NUMA_NODES`,
/// or [`NumaError::Syscall`] when the kernel rejects the policy call (for
/// example `MPOL_MF_STRICT` finding pages that cannot be rebound). Binding is
/// best-effort: callers should treat an error as a locality hint that could
/// not be honored.
pub unsafe fn bind_to_node(ptr: *mut u8, size: usize, node: NumaNodeId) -> Result<(), NumaError> {
    if usize::try_from(node.get())
        .ok()
        .is_none_or(|idx| idx >= MAX_NUMA_NODES)
    {
        return Err(NumaError::InvalidNode { node });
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
