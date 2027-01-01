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

struct NumaUnmapGuard<F: FnOnce(*mut u8, usize)> {
    raw: NonNull<u8>,
    mapped_len: usize,
    poison_byte: Option<u8>,
    release: Option<F>,
}

impl<F: FnOnce(*mut u8, usize)> Drop for NumaUnmapGuard<F> {
    fn drop(&mut self) {
        if let Some(byte) = self.poison_byte {
            // SAFETY: `self.raw` owns `self.mapped_len` live writable bytes and
            // `T::drop` has already finished (or unwound); scrubbing here ensures
            // sensitive data is overwritten before OS unmap on both normal and
            // unwinding paths.
            unsafe { core::ptr::write_bytes(self.raw.as_ptr(), byte, self.mapped_len) };
        }
        if let Some(release) = self.release.take() {
            release(self.raw.as_ptr(), self.mapped_len);
        }
    }
}

fn free_numa_with_release<'brand, P: AllocPolicy, T: ?Sized>(
    block: BrandedBlock<'brand, T>,
    raw: NonNull<u8>,
    mapped_len: usize,
    release: impl FnOnce(*mut u8, usize),
) {
    let _guard = NumaUnmapGuard {
        raw,
        mapped_len,
        poison_byte: P::ENABLE_POISONING.then_some(P::POISON_FREE_BYTE),
        release: Some(release),
    };
    // SAFETY: `block` is uniquely owned and `T::drop` runs before `_guard`
    // scrubs and unmaps the backing range, even if the destructor panics.
    unsafe { core::ptr::drop_in_place(block.as_ptr()) };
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

pub(crate) fn free_numa<'brand, P: AllocPolicy, T: ?Sized>(
    block: BrandedBlock<'brand, T>,
    raw: NonNull<u8>,
    mapped_len: usize,
) {
    free_numa_with_release::<P, T>(block, raw, mapped_len, |ptr, len| {
        // OS unmap failure cannot be recovered during drop/unwind.
        // SAFETY: `ptr`/`len` come from `NumaBuffer::allocate_page_granular`.
        let _released = unsafe { DefaultBackend::deallocate(ptr, len) };
    });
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
        free_numa::<P, T>(block.block, raw, mapped_len);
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
    if layout.size() == 0
        || !old_ptr.addr().is_multiple_of(layout.align())
        || layout.size() > usable
    {
        return Err(TieredReallocError {
            block,
            reason: ReallocFailure::InvalidSourceLayout {
                requested_size: layout.size(),
                alignment: layout.align(),
                usable_size: usable,
            },
        });
    }
    if P::MAX_ALLOC_SIZE_LIMIT != 0 && new_size > P::MAX_ALLOC_SIZE_LIMIT {
        return Err(TieredReallocError {
            block,
            reason: ReallocFailure::AllocationFailed,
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
    if P::ENABLE_POISONING {
        // SAFETY: `raw` owns `mapped_len` live writable bytes and the payload
        // has already been copied into `new_block` above.
        unsafe { core::ptr::write_bytes(raw.as_ptr(), P::POISON_FREE_BYTE, mapped_len) };
    }
    // OS unmap failure cannot be recovered after copying into `new_block`.
    // SAFETY: `raw`/`mapped_len` come from `NumaBuffer::allocate_page_granular`.
    let _released = unsafe { DefaultBackend::deallocate(raw.as_ptr(), mapped_len) };
    Ok(Some(new_block))
}

#[cfg(test)]
mod tests {
    use super::{alloc_numa, free_numa, realloc_numa};
    use crate::heap::ReallocFailure;
    use crate::tier::MemoryTier;
    use core::alloc::Layout;
    use mnemosyne_core::policy::AllocPolicy;
    use themis::NumaNodeId;

    struct CappedPolicy;
    impl mnemosyne_core::policy::private::Sealed for CappedPolicy {}
    impl AllocPolicy for CappedPolicy {
        const MAX_ALLOC_SIZE_LIMIT: usize = 1024;
        const ZERO_INITIALIZE: bool = false;
        const ENABLE_POISONING: bool = false;
    }

    #[test]
    fn realloc_numa_enforces_max_alloc_size_limit_and_zero_source_layout() {
        let layout = Layout::from_size_align(1024, 8).expect("layout");
        let block = alloc_numa::<CappedPolicy>(MemoryTier::Dram, layout, NumaNodeId::ZERO)
            .expect("numa alloc within cap");
        let crate::tiered_block::TieredBacking::NumaMapping {
            raw,
            mapped_len,
            node,
            ..
        } = block.backing
        else {
            panic!("expected NumaMapping");
        };

        // Growing past MAX_ALLOC_SIZE_LIMIT must fail even though mapped_len >= 4096.
        let Err(err) = realloc_numa::<CappedPolicy, u8>(block, raw, mapped_len, node, layout, 2048)
        else {
            panic!("must reject growth past MAX_ALLOC_SIZE_LIMIT");
        };
        assert!(matches!(err.reason, ReallocFailure::AllocationFailed));

        // Zero source layout size must return InvalidSourceLayout.
        let zero_layout = Layout::from_size_align(0, 8).expect("zero layout");
        let Err(err) =
            realloc_numa::<CappedPolicy, u8>(err.block, raw, mapped_len, node, zero_layout, 64)
        else {
            panic!("must reject zero source layout");
        };
        assert!(matches!(
            err.reason,
            ReallocFailure::InvalidSourceLayout { .. }
        ));
        free_numa::<CappedPolicy, u8>(err.block.block, raw, mapped_len);
    }

    #[test]
    fn free_numa_scrubs_backing_range_before_unmap_even_when_drop_panics() {
        extern crate std;
        use super::free_numa_with_release;
        use crate::brand::BrandedBlock;
        use core::marker::PhantomData;
        use core::ptr::NonNull;
        use mnemosyne_core::{HardenedPolicy, MemoryBackend};

        #[repr(C)]
        struct PanickingSecret {
            secret: [u8; 64],
        }

        impl Drop for PanickingSecret {
            fn drop(&mut self) {
                panic!("simulated destructor unwind during NUMA free");
            }
        }

        let layout = Layout::new::<PanickingSecret>();
        let block = alloc_numa::<HardenedPolicy>(MemoryTier::Dram, layout, NumaNodeId::ZERO)
            .expect("hardened numa alloc");
        let crate::tiered_block::TieredBacking::NumaMapping {
            raw, mapped_len, ..
        } = block.backing
        else {
            panic!("expected NumaMapping");
        };

        let typed_ptr: NonNull<PanickingSecret> = block.block.ptr.cast();
        // SAFETY: `typed_ptr` points to a fresh aligned mapping covering `PanickingSecret`.
        unsafe {
            typed_ptr
                .as_ptr()
                .write(PanickingSecret { secret: [0xA5; 64] });
        }
        let typed_block: BrandedBlock<'_, PanickingSecret> = BrandedBlock {
            ptr: typed_ptr,
            _marker: PhantomData,
        };

        let mut observed_all_poisoned = false;
        let mut release_called = false;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            free_numa_with_release::<HardenedPolicy, PanickingSecret>(
                typed_block,
                raw,
                mapped_len,
                |ptr, len| {
                    release_called = true;
                    // SAFETY: `ptr`/`len` is still mapped until `DefaultBackend::deallocate` runs below.
                    let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
                    observed_all_poisoned =
                        slice.iter().all(|&b| b == HardenedPolicy::POISON_FREE_BYTE);
                    // SAFETY: `ptr`/`len` came from `alloc_numa`.
                    let _released =
                        unsafe { mnemosyne_backend::DefaultBackend::deallocate(ptr, len) };
                },
            );
        }));

        assert!(result.is_err(), "destructor panic must propagate");
        assert!(
            release_called,
            "backing mapping must still be released on unwind"
        );
        assert!(
            observed_all_poisoned,
            "backing range must be scrubbed with POISON_FREE_BYTE before unmap even when T::drop unwinds"
        );
    }
}
