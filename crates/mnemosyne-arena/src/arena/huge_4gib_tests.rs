use super::*;
use crate::segment::pool::BackendPools;
use core::sync::atomic::{AtomicUsize, Ordering};
use mnemosyne_core::MemoryBackend;
use mnemosyne_core::constants::{ALLOC_PAGE_BYTES, SEGMENT_ALIGN};

struct MmapNoReserveBackend;

static POOLS: BackendPools = BackendPools::new();
static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static LAST_DEALLOC_SIZE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: Linux test-only backend using mmap(MAP_NORESERVE)/munmap; returns
// unique page-aligned mappings and reports true only when munmap succeeds.
unsafe impl MemoryBackend for MmapNoReserveBackend {
    unsafe fn allocate(size: usize) -> *mut u8 {
        // SAFETY: Anonymous private MAP_NORESERVE mapping reserves virtual
        // address space without backing physical RAM; MAP_FAILED is mapped to null.
        let p = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            core::ptr::null_mut()
        } else {
            p.cast()
        }
    }

    unsafe fn deallocate(ptr: *mut u8, size: usize) -> bool {
        DEALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        LAST_DEALLOC_SIZE.store(size, Ordering::Relaxed);
        // SAFETY: `ptr` and `size` match the mapping returned by `allocate`.
        unsafe { libc::munmap(ptr.cast(), size) == 0 }
    }
}

impl crate::segment::pool::private::Sealed for MmapNoReserveBackend {}

impl HasSegmentPool for MmapNoReserveBackend {
    fn pools() -> &'static BackendPools {
        &POOLS
    }
}

#[test]
fn huge_4gib_and_multiple_preserve_full_length() {
    let exact_mult = (8usize << 30) - SEGMENT_ALIGN - ALLOC_PAGE_BYTES;
    assert_eq!(
        (exact_mult + SEGMENT_ALIGN + ALLOC_PAGE_BYTES) % (1usize << 32),
        0
    );
    for size in [4usize << 30, exact_mult] {
        let expected = size + SEGMENT_ALIGN + ALLOC_PAGE_BYTES;
        DEALLOC_CALLS.store(0, Ordering::Relaxed);
        LAST_DEALLOC_SIZE.store(0, Ordering::Relaxed);
        // SAFETY: `size > 0` and `align = 8` is a valid power of two.
        let ptr = unsafe { allocate_large_or_huge::<MmapNoReserveBackend>(size, 8, false) };
        assert!(!ptr.is_null(), "mmap(MAP_NORESERVE) failed for {size}");
        // SAFETY: `ptr` is a live huge allocation returned above, so its
        // back-pointer slot and `Segment` header are initialized and live.
        let seg = unsafe { mnemosyne_core::types::huge_back_pointer(ptr) };
        // SAFETY: Exclusive ownership of `ptr`/`seg` is held throughout these
        // assertions until `deallocate_large_or_huge` releases the mapping.
        unsafe {
            assert_eq!((*seg).huge_mapping_bytes.get(), expected);
            assert_eq!((*seg).requested_bytes.get(), size);
            assert_eq!((*seg).pages[0].alloc_count, 0);
            assert!((*seg).huge_mapping_suffix_from(ptr) >= size);
            assert!(deallocate_large_or_huge::<MmapNoReserveBackend>(
                ptr,
                core::ptr::null_mut()
            ));
        }
        assert_eq!(DEALLOC_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(LAST_DEALLOC_SIZE.load(Ordering::Relaxed), expected);
    }
}
