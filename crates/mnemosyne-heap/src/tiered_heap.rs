//! Tier-aware heap façade on top of the internal raw heap.
//!
//! [`TieredHeap`] owns five typed [`crate::heap::Heap`] instances,
//! each a thin wrapper over one raw-heap monomorphization:
//!
//! | `TierSelection`     | Sub-heap backend                              |
//! |---------------------|-----------------------------------------------|
//! | `Host`              | [`mnemosyne_backend::MemoryBackendWrapper`]   |
//! | `HostPinned`        | [`mnemosyne_backend::CudaHostPinnedBackend`]  |
//! | `Device`             | [`mnemosyne_backend::CudaDeviceBackend`]      |
//! | `Hbm`               | [`mnemosyne_backend::CudaHbmBackend`]         |
//! | `Gddr`              | [`mnemosyne_backend::CudaGddrBackend`]       |
//!
//! All compiled-in sub-heaps share one higher-ranked `'brand` lifetime minted
//! by [`scope_tiered`] via [`melinoe::sync::thread_local_scope`]; each
//! sub-heap's [`crate::BrandedBlock`] carries the same brand so
//! [`TieredHeap::free`] can route a `TieredBlock` back to the right pool
//! using its carried [`crate::MemoryTier`]. The four CUDA sub-heaps are
//! compiled in only when the opt-in `cuda` feature is enabled; otherwise CUDA
//! tier placements return `None`.
//!
//! # Atlas ADR 0002 alignment
//!
//! Budget-only tiers `Registers` / `SharedMem` never pass through this
//! façade — they are kernel-side capacity vocabulary consumed by
//! [`mnemosyne_core::KernelResourceBudget`] (moirai-gpu occupancy and
//! hephaestus-{wgpu,cuda} launch planning) and not address space that
//! the allocator owns. [`TieredHeap::alloc`] returns `None` for those
//! tiers instead of fabricating a host/cheap fallback, so a misuse
//! surfaces at the call site rather than silently allocating in the
//! wrong pool.

use crate::brand::ThreadLocalToken;
use crate::heap::{Heap, ReallocFailure};
use crate::raw_heap::RawHeap;
use crate::tier::{MemoryTier, PlacementHint, tier_for};
use crate::tiered_backend::{TierSelection, TieredBackend};
use crate::tiered_block::{TieredBacking, TieredBlock, TieredReallocError, map_realloc_result};
use core::alloc::Layout;
use core::marker::PhantomData;
use melinoe::sync::thread_local_scope;
use melinoe::{ReadPermit, WritePermit};
use mnemosyne_core::AllocPolicy;

/// A tier-aware heap façade.
///
/// Holds typed [`Heap`] sub-heaps (host unconditionally, plus four CUDA
/// sub-heaps when the opt-in `cuda` feature is enabled) under one
/// higher-ranked `'brand` lifetime. [`alloc`](Self::alloc) routes a
/// `PlacementHint` to the right sub-heap and wraps the resulting
/// [`crate::BrandedBlock`] in a [`TieredBlock`] carrying the resolved tier;
/// [`free`](Self::free) and [`realloc`](Self::realloc) use the carried tier to
/// route the block back to the right sub-heap. Without the `cuda` feature,
/// CUDA tier placements return `None`.
///
/// Sub-heap backends are fixed at the type level (no runtime selection):
/// the dispatch table lives in [`TieredBackend::for_tier`]; this
/// façade just matches against the resulting [`TierSelection`].
pub struct TieredHeap<'brand, P: AllocPolicy> {
    host: Heap<'brand, P, mnemosyne_backend::MemoryBackendWrapper>,
    #[cfg(feature = "cuda")]
    device: Heap<'brand, P, mnemosyne_backend::CudaDeviceBackend>,
    #[cfg(feature = "cuda")]
    hbm: Heap<'brand, P, mnemosyne_backend::CudaHbmBackend>,
    #[cfg(feature = "cuda")]
    gddr: Heap<'brand, P, mnemosyne_backend::CudaGddrBackend>,
    #[cfg(feature = "cuda")]
    pinned: Heap<'brand, P, mnemosyne_backend::CudaHostPinnedBackend>,
}

// SAFETY: `TieredHeap<'brand, P>` is `Send` because each compiled-in sub-heap
// `Heap<'brand, P, B>` is `Send` per the existing
// `unsafe impl<'brand, P, B: HasSegmentPool> Send for Heap<'brand, P, B>`
// (`MemoryBackendWrapper` unconditionally, and the CUDA backends when the
// opt-in `cuda` feature is enabled, each implement `HasSegmentPool` in
// `mnemosyne-arena`); the sub-heaps' `Send` derives from the underlying
// `RawHeap`'s `unsafe impl<P, B: HasSegmentPool> Send for RawHeap<P, B>`. The
// `'brand` lifetime is captured by the sub-heaps' `_phantom` fields —
// no extra `PhantomData` is needed on this struct since `'brand` only
// appears transitively through the sub-heap types.
//
// The `'brand` invariant lifetime also enforces thread-locality at the
// API surface: the only way to mint a `'brand` is through
// [`scope_tiered`] / [`melinoe::sync::thread_local_scope`], which keeps
// the `ThreadLocalToken` (and therefore the heap) on the spawning
// thread. `unsafe impl Send` is the necessary trait surface so the
// heap can move between threads in pathological call patterns; the
// scope mint is what actually prevents cross-thread sharing at runtime.
unsafe impl<'brand, P: AllocPolicy> Send for TieredHeap<'brand, P> {}

impl<'brand, P: AllocPolicy> TieredHeap<'brand, P> {
    /// Allocates a block of memory and routes it to the right sub-heap
    /// based on `hint`.
    ///
    /// Returns `Some(TieredBlock)` if the resolved tier is host-allocatable
    /// *and* the sub-heap's `alloc` succeeded. Returns `None` for:
    /// - The budget-only tiers `Registers` / `SharedMem` (atlas
    ///   ADR 0002: GPU compiler-assigned / launch-declared capacity,
    ///   not address space), or
    /// - A sub-heap allocation failure (out of host memory; CUDA out
    ///   of pinned / device memory; etc.).
    ///
    /// `PlacementHint::Numa(node)` additionally binds the block to `node`
    /// via [`crate::numa::bind_to_node`] after allocation. The binding is
    /// best-effort (a placement *hint*): a failed kernel policy call leaves
    /// the allocation usable and is not surfaced as an allocation failure.
    ///
    /// The returned `TieredBlock::tier()` always matches
    /// [`crate::tier::tier_for`] applied to `hint`.
    #[inline]
    #[must_use = "dropping the result discards the allocation outcome"]
    pub fn alloc<Permit>(
        &self,
        permit: Permit,
        layout: Layout,
        hint: PlacementHint,
    ) -> Option<TieredBlock<'brand, u8>>
    where
        Permit: ReadPermit<'brand>,
    {
        let tier = tier_for(hint);
        match TieredBackend::for_tier(tier) {
            Some(TierSelection::Host) => {
                if layout.size() > 0
                    && let PlacementHint::Numa(node) = hint
                {
                    return crate::tiered_numa::alloc_numa::<P>(tier, layout, node);
                }
                let block = self.host.alloc(permit, layout)?;
                Some(TieredBlock {
                    block,
                    backing: TieredBacking::SubHeap { tier },
                })
            }
            #[cfg(feature = "cuda")]
            Some(TierSelection::HostPinned) => {
                self.pinned.alloc(permit, layout).map(|b| TieredBlock {
                    block: b,
                    backing: TieredBacking::SubHeap { tier },
                })
            }
            #[cfg(feature = "cuda")]
            Some(TierSelection::Device) => self.device.alloc(permit, layout).map(|b| TieredBlock {
                block: b,
                backing: TieredBacking::SubHeap { tier },
            }),
            #[cfg(feature = "cuda")]
            Some(TierSelection::Hbm) => self.hbm.alloc(permit, layout).map(|b| TieredBlock {
                block: b,
                backing: TieredBacking::SubHeap { tier },
            }),
            #[cfg(feature = "cuda")]
            Some(TierSelection::Gddr) => self.gddr.alloc(permit, layout).map(|b| TieredBlock {
                block: b,
                backing: TieredBacking::SubHeap { tier },
            }),
            #[cfg(not(feature = "cuda"))]
            Some(
                TierSelection::HostPinned
                | TierSelection::Device
                | TierSelection::Hbm
                | TierSelection::Gddr,
            ) => None,
            // None covers the budget-only tiers (`Registers`,
            // `SharedMem`): atlas ADR 0002 budgets that the GPU
            // compiler and kernel launch own, not address space the
            // allocator owns. Pairing with launch planning stays in
            // moirai-gpu occupancy and hephaestus-{wgpu,cuda} via
            // `mnemosyne_core::KernelResourceBudget`.
            None => {
                debug_assert!(
                    matches!(tier, MemoryTier::Registers | MemoryTier::SharedMem),
                    "non-budget-only `MemoryTier` reached the budget-only reject arm — dispatch-table drift between `tier_for` and `TieredBackend::for_tier`"
                );
                None
            }
        }
    }

    /// Frees a `TieredBlock` back to the sub-heap it was allocated from.
    ///
    /// Routed by `block.tier()`. Budget-only blocks cannot be allocated
    /// by [`Self::alloc`] and so cannot reach this method, but the
    /// unallocated match arm is preserved as `unreachable!()` style
    /// empty body for type-system completeness.
    #[inline]
    pub fn free<T: ?Sized, Permit>(&self, permit: &mut Permit, block: TieredBlock<'brand, T>)
    where
        for<'token> &'token mut Permit: WritePermit<'brand>,
    {
        let (inner, tier) = match block.backing {
            TieredBacking::NumaMapping {
                raw, mapped_len, ..
            } => {
                crate::tiered_numa::free_numa::<P, T>(block.block, raw, mapped_len);
                return;
            }
            TieredBacking::SubHeap { tier } => (block.block, tier),
        };
        match TieredBackend::for_tier(tier) {
            Some(TierSelection::Host) => self.host.free(permit, inner),
            #[cfg(feature = "cuda")]
            Some(TierSelection::HostPinned) => self.pinned.free(permit, inner),
            #[cfg(feature = "cuda")]
            Some(TierSelection::Device) => self.device.free(permit, inner),
            #[cfg(feature = "cuda")]
            Some(TierSelection::Hbm) => self.hbm.free(permit, inner),
            #[cfg(feature = "cuda")]
            Some(TierSelection::Gddr) => self.gddr.free(permit, inner),
            #[cfg(not(feature = "cuda"))]
            Some(
                TierSelection::HostPinned
                | TierSelection::Device
                | TierSelection::Hbm
                | TierSelection::Gddr,
            ) => {
                let _ = (permit, inner);
                debug_assert!(
                    false,
                    "CUDA-tier TieredBlock cannot be allocated without the `cuda` feature"
                );
            }
            // A `TieredBlock` carrying a budget-only tier cannot
            // exist via the safe `alloc` path; reaching this arm
            // means a non-alloc construction spliced a tier that
            // `TieredBackend::for_tier` rejects. Leaking is no worse
            // than the underlying unsoundness; the debug assertion
            // catches the regression under `cargo test`.
            None => debug_assert!(
                matches!(tier, MemoryTier::Registers | MemoryTier::SharedMem),
                "TieredBlock of a tier that `TieredBackend::for_tier` rejects leaked through a non-alloc construction path"
            ),
        }
    }

    /// Reallocates a `TieredBlock` in place on its sub-heap, carrying
    /// the same tier over to the new block.
    ///
    /// Returns `Ok(None)` if `new_size == 0` (the block is dropped per
    /// `Heap::realloc`'s zero-realloc contract). Invalid layouts and
    /// replacement allocation failures return [`TieredReallocError`] carrying
    /// the original block and tier, so failure cannot leak the source.
    /// On success the returned block's tier matches the input.
    ///
    /// # Errors
    ///
    /// Returns [`TieredReallocError`] when the requested layout is invalid or
    /// the replacement allocation cannot be obtained. The error owns the
    /// original block and its tier.
    #[inline]
    #[must_use = "dropping the result discards the realloc outcome"]
    pub fn realloc<T: ?Sized, Permit>(
        &self,
        permit: &mut Permit,
        block: TieredBlock<'brand, T>,
        layout: Layout,
        new_size: usize,
    ) -> Result<Option<TieredBlock<'brand, u8>>, TieredReallocError<'brand, T>>
    where
        for<'token> &'token mut Permit: WritePermit<'brand>,
    {
        let (inner, tier) = match block.backing {
            TieredBacking::NumaMapping {
                raw,
                mapped_len,
                node,
                ..
            } => {
                return crate::tiered_numa::realloc_numa::<P, T>(
                    block, raw, mapped_len, node, layout, new_size,
                );
            }
            TieredBacking::SubHeap { tier } => (block.block, tier),
        };
        match TieredBackend::for_tier(tier) {
            Some(TierSelection::Host) => {
                map_realloc_result(tier, self.host.realloc(permit, inner, layout, new_size))
            }
            #[cfg(feature = "cuda")]
            Some(TierSelection::HostPinned) => {
                map_realloc_result(tier, self.pinned.realloc(permit, inner, layout, new_size))
            }
            #[cfg(feature = "cuda")]
            Some(TierSelection::Device) => {
                map_realloc_result(tier, self.device.realloc(permit, inner, layout, new_size))
            }
            #[cfg(feature = "cuda")]
            Some(TierSelection::Hbm) => {
                map_realloc_result(tier, self.hbm.realloc(permit, inner, layout, new_size))
            }
            #[cfg(feature = "cuda")]
            Some(TierSelection::Gddr) => {
                map_realloc_result(tier, self.gddr.realloc(permit, inner, layout, new_size))
            }
            #[cfg(not(feature = "cuda"))]
            Some(
                TierSelection::HostPinned
                | TierSelection::Device
                | TierSelection::Hbm
                | TierSelection::Gddr,
            ) => {
                let _ = (permit, layout, new_size);
                debug_assert!(
                    false,
                    "CUDA-tier TieredBlock cannot be allocated without the `cuda` feature"
                );
                Err(TieredReallocError {
                    block: TieredBlock {
                        block: inner,
                        backing: TieredBacking::SubHeap { tier },
                    },
                    reason: ReallocFailure::AllocationFailed,
                })
            }
            // See `alloc` / `free` rationale: a budget-only-tier
            // `TieredBlock` cannot reach this path through a safe
            // construction. Debug-assert the invariant; the empty body
            // is the type-system completion for the budget-only arm.
            None => {
                debug_assert!(
                    matches!(tier, MemoryTier::Registers | MemoryTier::SharedMem),
                    "TieredBlock of a budget-only tier reached realloc — non-alloc construction path"
                );
                let _ = layout;
                let _ = new_size;
                Err(TieredReallocError {
                    block: TieredBlock {
                        block: inner,
                        backing: TieredBacking::SubHeap { tier },
                    },
                    reason: ReallocFailure::AllocationFailed,
                })
            }
        }
    }
}

/// Mints one compile-time unique brand and constructs a [`TieredHeap`].
///
/// Mirrors [`crate::brand::scope`] but constructs the compiled-in typed
/// sub-heaps (host unconditionally, plus four CUDA sub-heaps when the opt-in
/// `cuda` feature is enabled) sharing the same brand, then hands both to the
/// closure. The higher-ranked `'brand` keeps the heap and the token capability
/// provably paired for the scope's lifetime; they cannot escape the
/// closure because the melinoe [`ThreadLocalToken`] is `!Send + !Sync`
/// and the `'brand` lifetime is higher-ranked and scoped.
///
/// # Examples
///
/// ```
/// use mnemosyne_core::StandardPolicy;
/// use mnemosyne_heap::{tiered_heap::scope_tiered, tier::{MemoryTier, PlacementHint}};
/// use core::alloc::Layout;
///
/// scope_tiered::<StandardPolicy, _, _>(|tiered, mut token| {
///     let block = tiered
///         .alloc(&token, Layout::from_size_align(64, 8).unwrap(), PlacementHint::default())
///         .expect("default hint must route to host DRAM");
///     assert_eq!(block.tier(), MemoryTier::Dram);
///     tiered.free(&mut token, block);
/// });
/// ```
pub fn scope_tiered<P: AllocPolicy, F, R>(f: F) -> R
where
    F: for<'brand> FnOnce(TieredHeap<'brand, P>, ThreadLocalToken<'brand>) -> R,
{
    thread_local_scope(|token| {
        mnemosyne_local::internal::ensure_options_initialized();
        let heap: TieredHeap<'_, P> = TieredHeap {
            host: Heap {
                raw: RawHeap::<P, mnemosyne_backend::MemoryBackendWrapper>::new(),
                _phantom: PhantomData,
            },
            #[cfg(feature = "cuda")]
            device: Heap {
                raw: RawHeap::<P, mnemosyne_backend::CudaDeviceBackend>::new(),
                _phantom: PhantomData,
            },
            #[cfg(feature = "cuda")]
            hbm: Heap {
                raw: RawHeap::<P, mnemosyne_backend::CudaHbmBackend>::new(),
                _phantom: PhantomData,
            },
            #[cfg(feature = "cuda")]
            gddr: Heap {
                raw: RawHeap::<P, mnemosyne_backend::CudaGddrBackend>::new(),
                _phantom: PhantomData,
            },
            #[cfg(feature = "cuda")]
            pinned: Heap {
                raw: RawHeap::<P, mnemosyne_backend::CudaHostPinnedBackend>::new(),
                _phantom: PhantomData,
            },
        };
        f(heap, token)
    })
}
