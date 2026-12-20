//! Windows NUMA primitives: `VirtualAllocExNuma` chunked per-node commit
//! for interleave allocation. Node binding of existing allocations has no
//! Windows equivalent and is served by the [`super::fallback`] no-op.

use super::{FIRST_TOUCH_STRIDE, NumaBuffer, NumaError};
use core::alloc::Layout;
use core::num::NonZeroUsize;
use core::ptr::NonNull;
use mnemosyne_core::align::checked_align_up;

/// Windows implementation of [`super::allocate_interleaved`].
///
/// Uses `VirtualAllocExNuma` with per-node chunked commits when the topology
/// reports more than one node, and `DefaultBackend::allocate` (`VirtualAlloc`)
/// otherwise. Both paths return a [`NumaBuffer`] released uniformly via
/// `VirtualFree(MEM_RELEASE)` on drop.
///
/// # Errors
///
/// Returns [`NumaError::Allocation`] when the host allocation itself fails.
pub fn allocate_interleaved(layout: Layout) -> Result<NumaBuffer, NumaError> {
    mod win_numa {
        use core::ffi::c_void;

        unsafe extern "system" {
            pub fn VirtualAllocExNuma(
                h_process: *mut c_void,
                lp_address: *mut c_void,
                dw_size: usize,
                fl_allocation_type: u32,
                fl_protect: u32,
                nnd_preferred: u32,
            ) -> *mut c_void;
            pub fn VirtualFree(lp_address: *mut c_void, dw_size: usize, dw_free_type: u32) -> i32;
            pub fn GetCurrentProcess() -> *mut c_void;
        }

        pub const MEM_COMMIT: u32 = 0x1000;
        pub const MEM_RESERVE: u32 = 0x2000;
        pub const MEM_RELEASE: u32 = 0x8000;
        pub const PAGE_READWRITE: u32 = 0x04;
    }

    let topology = themis::CpuTopology::detect();
    let nodes = topology.as_ref().map_or(&[][..], |t| t.numa_nodes());
    if nodes.len() <= 1 {
        return NumaBuffer::allocate_page_granular(layout).map(|(buf, _)| buf);
    }

    let req = layout.size();
    let oom = NumaError::Allocation {
        requested_bytes: req,
    };
    if req == 0 {
        return Err(oom);
    }
    let page_size = mnemosyne_arena::numa::os_page_size().unwrap_or(FIRST_TOUCH_STRIDE);
    let aligned_len = checked_align_up(req, page_size).ok_or(oom)?;
    let align = layout.align();
    let mapped_len = if align <= page_size {
        aligned_len
    } else {
        aligned_len.checked_add(align).ok_or(oom)?
    };
    let chunk_size = (mapped_len / nodes.len() / page_size).max(1) * page_size;

    // SAFETY: `GetCurrentProcess` returns the pseudo-handle of the calling process.
    let process = unsafe { win_numa::GetCurrentProcess() };

    // SAFETY: `VirtualAllocExNuma` with a null address reserves `mapped_len` bytes.
    let base_ptr = unsafe {
        win_numa::VirtualAllocExNuma(
            process,
            core::ptr::null_mut(),
            mapped_len,
            win_numa::MEM_RESERVE,
            win_numa::PAGE_READWRITE,
            0,
        )
    };
    let Some(raw) = NonNull::new(base_ptr.cast::<u8>()) else {
        return Err(oom);
    };

    let mut offset = 0usize;
    let mut current_node = 0usize;
    while offset < mapped_len {
        let commit_size = chunk_size.min(mapped_len - offset);
        // SAFETY: `offset` stays within the reserved `mapped_len`-byte region
        // and `raw` is a byte pointer (`*mut u8`).
        let chunk_ptr = unsafe { raw.as_ptr().add(offset).cast::<core::ffi::c_void>() };
        let preferred = nodes.get(current_node).map_or(0, |n| n.id.get());
        // SAFETY: committing a sub-range of the reserved region with `MEM_COMMIT`.
        let result = unsafe {
            win_numa::VirtualAllocExNuma(
                process,
                chunk_ptr,
                commit_size,
                win_numa::MEM_COMMIT,
                win_numa::PAGE_READWRITE,
                preferred,
            )
        };
        if result.is_null() {
            // SAFETY: `base_ptr` is the reserved region; `MEM_RELEASE` frees it.
            unsafe { win_numa::VirtualFree(base_ptr, 0, win_numa::MEM_RELEASE) };
            return Err(oom);
        }
        offset += commit_size;
        current_node = (current_node + 1) % nodes.len();
    }

    let ptr = if align <= page_size {
        raw
    } else {
        let Some(aligned_addr) =
            checked_align_up(raw.addr().get(), align).and_then(NonZeroUsize::new)
        else {
            // SAFETY: `base_ptr` is the region reserved above.
            unsafe { win_numa::VirtualFree(base_ptr, 0, win_numa::MEM_RELEASE) };
            return Err(oom);
        };
        raw.with_addr(aligned_addr)
    };

    Ok(NumaBuffer::from_raw_mapping(raw, ptr, req, mapped_len))
}
