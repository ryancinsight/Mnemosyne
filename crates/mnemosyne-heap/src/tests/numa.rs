//! NUMA binding, interleave allocation, and first-touch tests.
//!
//! The Linux paths are exercised only when they are deterministic without
//! NUMA hardware: `mbind` on a freshly allocated (unfaulted) region to node
//! zero succeeds on any Linux system, and an out-of-range node id fails in
//! the wrapper before any kernel call. The tiered-heap Numa routing test
//! asserts the best-effort contract — a block is returned whether or not
//! the policy call succeeded — so it is portable across platforms. Miri
//! excludes only the platform-boundary tests because it cannot execute the
//! Linux `mbind` syscall or Windows NUMA FFI; native runs retain those checks.

use super::*;
#[cfg(target_os = "linux")]
use crate::numa::NumaError;
use crate::numa::{allocate_interleaved, bind_to_node, first_touch};
use crate::tier::{MemoryTier, PlacementHint, tier_for};
use crate::tiered_heap::scope_tiered;
use core::alloc::Layout;
use mnemosyne_core::StandardPolicy;
use themis::NumaNodeId;

#[test]
#[cfg_attr(
    miri,
    ignore = "NUMA placement uses unsupported platform calls under Miri"
)]
fn allocate_interleaved_returns_usable_aligned_memory() {
    let layout = Layout::from_size_align(64, 8).expect("valid layout");
    let mut buf = allocate_interleaved(layout).expect("interleaved allocation succeeds");
    assert!(
        buf.as_ptr().addr().is_multiple_of(4096),
        "page-aligned base even for align=8"
    );
    assert_eq!(buf.len(), 64);
    buf.as_uninit_slice_mut()[0].write(0xabu8);
    // SAFETY: byte 0 was initialized immediately above.
    assert_eq!(unsafe { buf.as_uninit_slice()[0].assume_init() }, 0xabu8);
    #[cfg(all(target_os = "linux", not(miri)))]
    {
        // SAFETY: `buf.as_ptr()` points to a live mapping owned by `buf`.
        let mode = unsafe { mnemosyne_arena::numa::query_page_policy(buf.as_ptr()) }
            .expect("get_mempolicy(MPOL_F_ADDR) succeeds");
        assert_eq!(mode, mnemosyne_arena::numa::MPOL_INTERLEAVE);
    }
}

#[test]
fn first_touch_is_idempotent_and_touches_every_page() {
    let layout = Layout::from_size_align(3 * 4096, 4096).expect("valid layout");
    // SAFETY: fresh allocation, released below.
    let ptr = unsafe { std::alloc::alloc(layout) };
    assert!(!ptr.is_null(), "std alloc succeeds");
    // SAFETY: `ptr` is live for `layout.size()` bytes and writable.
    unsafe { first_touch(ptr, layout.size()) };
    // SAFETY: same range, still live; the first byte of each stride slot was
    // written as zero by the touch.
    for offset in (0..layout.size()).step_by(4096) {
        assert_eq!(
            unsafe { core::ptr::read(ptr.add(offset)) },
            0u8,
            "touched byte at offset {offset} reads zero"
        );
    }
    // Idempotence: a second pass must not fault or alter values.
    // SAFETY: same live range.
    unsafe { first_touch(ptr, layout.size()) };
    // SAFETY: deallocate exactly the allocation `ptr` came from.
    unsafe { std::alloc::dealloc(ptr, layout) };
}

#[test]
#[cfg_attr(
    miri,
    ignore = "NUMA binding uses unsupported platform calls under Miri"
)]
fn bind_to_node_on_fresh_allocation_is_ok() {
    let layout = Layout::from_size_align(64 * 1024, 4096).expect("valid layout");
    // SAFETY: fresh mmap-backed allocation (unfaulted), released below.
    let ptr = unsafe { std::alloc::alloc(layout) };
    assert!(!ptr.is_null(), "std alloc succeeds");
    // SAFETY: `ptr` is a live allocation of `layout.size()` bytes; on Linux
    // the pages are unfaulted so `mbind(MPOL_BIND | MPOL_MF_STRICT)` to node
    // zero succeeds; elsewhere the call is a documented no-op.
    let result = unsafe { bind_to_node(ptr, layout.size(), NumaNodeId::ZERO) };
    assert_eq!(
        result,
        Ok(()),
        "binding a fresh allocation to node zero succeeds"
    );
    // SAFETY: deallocate exactly the allocation `ptr` came from.
    unsafe { std::alloc::dealloc(ptr, layout) };
}

#[cfg(target_os = "linux")]
#[test]
fn bind_to_node_rejects_out_of_range_node_and_unaligned_ptr() {
    let layout = Layout::from_size_align(4096, 4096).expect("valid layout");
    // SAFETY: fresh allocation, released below.
    let ptr = unsafe { std::alloc::alloc(layout) };
    assert!(!ptr.is_null(), "std alloc succeeds");
    // SAFETY: `ptr` is live; both checks return before any kernel call.
    let bad_node = unsafe { bind_to_node(ptr, layout.size(), NumaNodeId::new(u32::MAX)) };
    assert!(matches!(bad_node, Err(NumaError::InvalidNode { .. })));
    // SAFETY: `ptr.add(8)` stays inside the live page and fails before syscall.
    let unaligned = unsafe { bind_to_node(ptr.add(8), 64, NumaNodeId::ZERO) };
    assert!(matches!(unaligned, Err(NumaError::Unaligned { .. })));
    // SAFETY: deallocate exactly the allocation `ptr` came from.
    unsafe { std::alloc::dealloc(ptr, layout) };
}

#[cfg_attr(
    miri,
    ignore = "NUMA binding uses unsupported platform calls under Miri"
)]
#[test]
fn tiered_alloc_numa_hint_is_page_aligned_and_survives_realloc() {
    #[cfg(target_pointer_width = "64")]
    assert_eq!(
        core::mem::size_of::<crate::tiered_block::TieredBlock<'static, u8>>(),
        32
    );
    assert_eq!(
        tier_for(PlacementHint::Numa(NumaNodeId::ZERO)),
        MemoryTier::Dram
    );
    scope_tiered::<StandardPolicy, _, _>(|tiered, mut token| {
        let layout = Layout::from_size_align(64, 8).expect("valid layout");
        let block = tiered
            .alloc(&token, layout, PlacementHint::Numa(NumaNodeId::ZERO))
            .expect("Numa hint allocates a dedicated page-granular mapping");
        assert_eq!(block.tier(), MemoryTier::Dram);
        assert!(block.as_ptr().addr().is_multiple_of(4096));
        #[cfg(all(target_os = "linux", not(miri)))]
        {
            // SAFETY: `block` owns a live mapping.
            let mode = unsafe { mnemosyne_arena::numa::query_page_policy(block.as_ptr()) }
                .expect("get_mempolicy(MPOL_F_ADDR) succeeds");
            assert_eq!(mode, mnemosyne_arena::numa::MPOL_BIND);
        }
        // SAFETY: `block` is live for at least 64 bytes.
        unsafe { core::ptr::write(block.as_ptr(), 0x5au8) };
        let grown = tiered
            .realloc(&mut token, block, layout, 8192)
            .expect("NUMA grow realloc succeeds")
            .expect("non-zero realloc returns block");
        assert!(grown.as_ptr().addr().is_multiple_of(4096));
        // SAFETY: first byte was copied across grow realloc.
        assert_eq!(unsafe { core::ptr::read(grown.as_ptr()) }, 0x5au8);
        let grown_layout = Layout::from_size_align(8192, 8).expect("valid layout");
        let shrunk = tiered
            .realloc(&mut token, grown, grown_layout, 128)
            .expect("NUMA shrink realloc succeeds")
            .expect("non-zero realloc returns block");
        assert!(shrunk.as_ptr().addr().is_multiple_of(4096));
        // SAFETY: first byte was copied across shrink realloc.
        assert_eq!(unsafe { core::ptr::read(shrunk.as_ptr()) }, 0x5au8);
        let shrunk_layout = Layout::from_size_align(128, 8).expect("valid layout");
        assert!(
            tiered
                .realloc(&mut token, shrunk, shrunk_layout, 0)
                .expect("NUMA zero realloc succeeds")
                .is_none()
        );
    });
}
