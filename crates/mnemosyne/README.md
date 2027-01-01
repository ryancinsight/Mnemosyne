# mnemosyne-memory

The public shell of [Mnemosyne](https://github.com/ryancinsight/mnemosyne), a
concurrent user-space memory allocator written entirely in Rust. The library
name is `mnemosyne`; the crates.io package is `mnemosyne-memory`.

```toml
[dependencies]
mnemosyne-memory = "0.18.0-alpha.6"
```

For library-owned buffers use Region, RegionSlice or ByteRegion directly.
They retain the Mnemosyne policy without replacing the application allocator.
Only a process owner should install a global allocator.

```rust
use mnemosyne::Mnemosyne;

#[global_allocator]
static ALLOCATOR: Mnemosyne = Mnemosyne;
```

## Scratch ownership

`AlignedVec`, `ScratchPool`, `ScratchBank` and `aligned_vec!` use Mnemosyne
even under a separate host allocator. Keep the same owner through drains
and consuming iterators. A pool belongs to one thread at a time.
Use slices to share initialized data across allocator boundaries.
Conversion to or from Vec and Box copies. For process-owned buffers
import all scratch types and the literal from mnemosyne-arena instead.
Do not invoke scratch allocation from allocator initialization or hooks.

## Fixed storage with runtime alignment

Use `ByteRegion::try_new(bytes, alignment)` when the request includes space
outside an array, such as a page for a measurement lane. For an empty
array with a nonempty guard, pass the guard size. A zero byte request
does not allocate. The returned pointer is valid only while the owner
lives. Initialize before reading and destroy live values before release.

The byte owner retains the original base and requested layout. A typed
`Region` instead derives its layout from the count and type. Both compute
the same checked backing layout, including extended alignment, and free
the provider base. This keeps dynamic alignment out of typed handles.
Invalid layouts fail before dispatch. Allocation refusal returns
`RegionError::AllocationFailed`. The region integration test checks both
boundaries and release from a different thread.

## Shared ownership without changing the global allocator

```rust
use mnemosyne::Shared;

let owner = Shared::new([17, 29]);
let reader = owner.clone();
drop(owner);
assert_eq!(*reader, [17, 29]);
```

The handle is one pointer. A clone increments the strong count without
allocating. Only shared access is exposed. Strong cycles retain their
allocations. The final owner may run the destructor on another thread
when the payload is both Send and Sync.

## Fixed typed storage

`Region::<T>::try_new(count)` reserves uninitialized slots. Use
`Region::<T, 64>` for a minimum cache alignment of 64 bytes. The owner
releases storage only. Initialize values before reading and drop live
values before releasing the region. Never free the slot address directly.

Above segment alignment, the handle retains the original base and derives
the aligned address inside the allocation. `Shared<T>` uses this same
storage policy. Large by-value arguments may require a larger thread
stack independently of heap alignment.

## What this crate provides

- `Mnemosyne` — the global allocator, routed to `StandardPolicy`.
- `MnemosyneAllocator<P: AllocPolicy>` — the same allocator with a compile-time
  policy injected. `SecurePolicy` adds zero-initialization on allocation and
  `0xDE` poisoning at the deallocation boundary; because the policy is a
  zero-sized type, the unused branch is eliminated at compile time.
- `memory_stats()` / `backend_memory_stats()` — mapping, purge, and thread-cache
  telemetry.
- `configure()` / `get_options()` — runtime tuning of segment retention and
  purge cadence.
- `usable_size(ptr)` — the allocator's actual reservation for a pointer, the
  equivalent of `mi_usable_size` / `malloc_usable_size`.
- `reset()` / `purge()` — RSS reduction, with and without surrendering address
  space.
- `scratch` — aligned scratch lanes for `f32`, `f64`, and `u8`.
- `counting` — `CountingAllocator<A>`, a `GlobalAlloc` wrapper that counts
  allocations, reallocations, deallocations, and bytes per thread, and
  `measure`, which returns a closure's value with the counts its thread
  produced, for allocation-budget tests that must not see other threads.
  Enable `allocation-attempts` and wrap the test allocator in
  `counting::AttemptAllocator` to use `counting::measure_attempts`. This counts
  failed requests too and charges every resize its full target size. Nest
  the wrappers to collect both measurements independently.
- Branded heap re-exports (`branded_scope`, `BrandedBox`, `BrandedVec`,
  `BrandedCell`) behind the `branded` feature.
- Opt-in CUDA runtime state behind the default-OFF `cuda` feature (enables CUDA
  backend segment pools, `decay_step` sweeps, per-thread TLS slots, and
  `TieredHeap` CUDA sub-heaps; `mnemosyne-backend`'s zero-sized CUDA backend
  types and `mnemosyne-heap`'s `TierSelection` remain unconditionally exported).

The design follows mimalloc's free-list sharding and segment/page geometry and
snmalloc's message-passing cross-thread frees. See the
[repository README](https://github.com/ryancinsight/mnemosyne#readme) for the
mechanism-to-source-paper table.

Licensed under MIT OR Apache-2.0.
