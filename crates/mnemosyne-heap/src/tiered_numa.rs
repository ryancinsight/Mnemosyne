//! Dedicated page-granular NUMA allocation, free, and realloc helpers for
//! [`crate::tiered_heap::TieredHeap`].

use crate::brand::BrandedBlock;
use crate::heap::ReallocFailure;
use crate::numa::NumaBuffer;
use crate::tier::MemoryTier;
use crate::tiered_block::{TieredBacking, TieredBlock, TieredReallocError};
use core::alloc::Layout;
use core::marker::PhantomData;
use core::ptr::NonNull;
use mnemosyne_backend::DefaultBackend;
use mnemosyne_core::{AllocPolicy, MemoryBackend};
use themis::NumaNodeId;

struct NumaUnmapGuard {
    raw: NonNull<u8>,
    mapped_len: usize,
}

impl Drop for NumaUnmapGuard {
    fn drop(&mut self) {
        // OS unmap failure cannot be recovered during drop/unwind.
        // SAFETY: `self.raw`/`self.mapped_len` come from `NumaBuffer::allocate_page_granular`.
        let _released = unsafe { DefaultBackend::deallocate(self.raw.as_ptr(), self.mapped_len) };
    }
}

pub(crate) fn alloc_numa<'brand, P: AllocPolicy>(
    tier: MemoryTier,
    layout: Layout,
    node: NumaNodeId,
) -> Option<TieredBlock<'brand, u8>> {
    if layout.size() == 0
        || (P::MAX_ALLOC_SIZE_LIMIT != 0 && layout.size() > P::MAX_ALLOC_SIZE_LIMIT)
    {
        return None;
    }
    let (buf, aligned_len) = NumaBuffer::allocate_page_granular(layout).ok()?;
    // SAFETY: `buf` owns an unfaulted page-aligned mapping of `aligned_len` bytes.
    let _ = unsafe { crate::numa::bind_to_node(buf.as_ptr(), aligned_len, node) };
    // SAFETY: `buf.as_ptr()` covers at least `layout.size()` writable bytes.
    unsafe {
        mnemosyne_local::internal::initialize_allocated_bytes::<P>(buf.as_ptr(), layout.size());
    }
    let (raw, ptr, _, mapped_len) = buf.into_raw_parts();
    Some(TieredBlock {
        block: BrandedBlock {
            ptr,
            _marker: PhantomData,
        },
        backing: TieredBacking::NumaMapping {
            raw,
            mapped_len,
            node,
            tier,
        },
    })
}

pub(crate) fn free_numa<'brand, T: ?Sized>(
    block: BrandedBlock<'brand, T>,
    raw: NonNull<u8>,
    mapped_len: usize,
) {
    let _guard = NumaUnmapGuard { raw, mapped_len };
    // SAFETY: `block` is uniquely owned and `T::drop` runs before `_guard`
    // unmaps the backing range, even if the destructor panics.
    unsafe { core::ptr::drop_in_place(block.as_ptr()) };
}

pub(crate) fn realloc_numa<'brand, P: AllocPolicy, T: ?Sized>(
    block: TieredBlock<'brand, T>,
    raw: NonNull<u8>,
    mapped_len: usize,
    node: NumaNodeId,
    layout: Layout,
    new_size: usize,
) -> Result<Option<TieredBlock<'brand, u8>>, TieredReallocError<'brand, T>> {
    if new_size == 0 {
        free_numa(block.block, raw, mapped_len);
        return Ok(None);
    }
    let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
        return Err(TieredReallocError {
            block,
            reason: ReallocFailure::InvalidLayout {
                new_size,
                alignment: layout.align(),
            },
        });
    };
    let old_ptr = block.block.as_ptr().cast::<u8>();
    let end = raw.addr().get().saturating_add(mapped_len);
    let usable = end.saturating_sub(old_ptr.addr());
    if !old_ptr.addr().is_multiple_of(layout.align()) || layout.size() > usable {
        return Err(TieredReallocError {
            block,
            reason: ReallocFailure::InvalidSourceLayout {
                requested_size: layout.size(),
                alignment: layout.align(),
                usable_size: usable,
            },
        });
    }
    let tier = block.tier();
    if !P::ZERO_INITIALIZE
        && !P::ENABLE_POISONING
        && new_size <= usable
        && new_size >= layout.size() / 2
        && let Some(ptr) = NonNull::new(old_ptr)
    {
        return Ok(Some(TieredBlock {
            block: BrandedBlock {
                ptr,
                _marker: PhantomData,
            },
            backing: TieredBacking::NumaMapping {
                raw,
                mapped_len,
                node,
                tier,
            },
        }));
    }
    let Some(new_block) = alloc_numa::<P>(tier, new_layout, node) else {
        return Err(TieredReallocError {
            block,
            reason: ReallocFailure::AllocationFailed,
        });
    };
    // SAFETY: `old_ptr` and `new_block` are distinct live mappings covering
    // at least `layout.size()` and `new_size` bytes respectively.
    unsafe {
        core::ptr::copy_nonoverlapping(old_ptr, new_block.as_ptr(), layout.size().min(new_size));
    }
    // OS unmap failure cannot be recovered after copying into `new_block`.
    // SAFETY: `raw`/`mapped_len` come from `NumaBuffer::allocate_page_granular`.
    let _released = unsafe { DefaultBackend::deallocate(raw.as_ptr(), mapped_len) };
    Ok(Some(new_block))
}
