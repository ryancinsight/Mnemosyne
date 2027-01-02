# Changelog

## Core 0.10.0-alpha.1 and Memory 0.18.0-alpha.6 — Unreleased

### Changed

- [arch] Bind fallible scratch allocation and typed byte-pool borrowing to the selected owner. Both public scratch error paths remain available.

### Added

- [arch] ADR 0016 moves fixed typed, initialized and byte storage into
  Core. Explicit policies retain the allocator supplied at construction.

### Breaking

- [arch] Move imports of the unreleased Arena policy and backing modules
  to `mnemosyne_core::region`. Implement ConstAllocator only after proving
  moves preserve live allocations. Hosted callers keep the Memory
  constructors. Freestanding applications provide a global allocator
  and use Core with defaults disabled. See [the migration contract](crates/mnemosyne-core/fixed-regions.md).
- [arch] Use matching prereleases of Backend 0.12.0-alpha.1, Prof and
  Hardened 0.9.0-alpha.1, Arena, Local and Heap 0.15.0-alpha.2,
  Decay 0.11.0-alpha.2 and C Shim 0.9.0-alpha.2. Build Util is unchanged.

## Memory 0.18.0-alpha.5 and Arena 0.15.0-alpha.1 — Unreleased

### Breaking

- [arch] ADR 0015 binds Memory scratch to Mnemosyne. Import all owning
  scratch types, iterators and the literal macro from the same crate.
  Choose Memory for provider hooks or Arena for process ownership.
  Exchange slices across that boundary. Memory copies when converting
  to or from a process Vec or Box, including matching layouts. Arena
  retains its exact-fit transfer rules. Existing allocations must be
  released by their original owner. There is no forwarding interval for
  this prerelease because the same constructor cannot select both owners.
- [minor] The single Arena graph also requires Decay 0.11.0-alpha.1,
  Local and Heap 0.15.0-alpha.1 and C Shim 0.9.0-alpha.1. Update direct
  requirements together. No global allocator installation is required.

## Memory 0.18.0-alpha.4 [minor] — initialized storage

RegionSlice owns a fixed initialized region. It drops only the initialized prefix
on failure and retains the original allocation through remote release. Verify
Horae #198 and Harmonia #159 against the packaged provider before rollout.

## Unreleased

- [patch] local (#484): Initialize the per-CPU cache directly in aligned
  storage without calling the global allocator. A failed first free can
  fall back to the page-local list. Direct handle dereference keeps its
  existing allocation-error behavior.

- [patch] local: `arm_thread_exit` keeps its published two-argument signature
  again, now deprecated. Round 5 (#454) had added a third `clear_quick`
  parameter to it, which broke the API in a patch and stopped the release gate
  on every run since Dec 31. The three-argument form is now
  `arm_thread_exit_clearing`, and the selector macro calls it, so the
  quick-pointer reset at thread exit is unchanged.

## mnemosyne-memory 0.18.0-alpha.3 — Unreleased

### Added

- [minor] #480 adds `ByteRegion::try_new(bytes, alignment)` for independent
  byte counts and runtime alignment. Typed regions retain their two-word layout.

## mnemosyne-memory 0.18.0-alpha.2 — Unreleased

### Added

- [minor] `Region<T, MIN_ALIGN>` provides fixed typed storage through
  Mnemosyne. Empty and zero-sized arrays retain their alignment without
  an allocation. The caller manages element initialization and destruction.

### Fixed

- [patch] Shared owners now keep the provider base for release when the
  payload alignment exceeds a segment. Release also runs on unwind (#472).

## mnemosyne-memory 0.18.0-alpha.1 — Unreleased

### Added

- [minor] `Shared<T>` stores a strong count and payload in one Mnemosyne
  allocation without changing the process allocator. The last owner releases
  storage on its own thread, including during destructor unwind (#466).

## mnemosyne-arena 0.15.0-alpha.2 — Unreleased

### Fixed

- [patch] Demonstrate natural alignment for scratch elements covered by
  the bytemuck blanket implementation (#477).
- [patch] Keep logical capacity and alignment without requesting storage
  for zero-sized scratch elements (#471).
- Rejected bounded scratch growth preserves the previous release target. A callback panic retains an admitted request (#460).
- Complex scratch elements remain available when both the eunomia and bytemuck features are enabled (#461).

## mnemosyne-memory-core 0.9.3

### Fixed

- [patch] Keep hosted topology manifests unchanged while Core selects
  its own Themis features (#482).

- [patch] Disabling Core defaults now removes the implicit Themis std
  feature. Hosted members retain their previous feature selection (#474).

## Mnemosyne 0.17.0 cohort

### Breaking

- [minor] Domain policy, reservation and tile APIs now require exact byte
  roles (#441). Wrap domain capacity with `DomainCapacityBytes::new` and
  pass `ReservationBytes` to reserve, release and staging. Release the
  original request. The returned `ReservedBytes` is the aggregate total.
- [minor] Supply `ActivationBytes`, `WeightBytes` and `ScratchBytes` to
  `AcceleratorTileBudget::new`. Use `SramCapacityBytes::UNKNOWN` when the
  device reports no capacity. `resident_tiles` preserves a known saturated
  count as `Some(u32::MAX)`. Converting to Aequitas bits remains fallible.
- The coupled packages now require core 0.9, backend 0.11, arena 0.14,
  decay 0.10, prof 0.8, local 0.14 and heap 0.14. Upgrade the memory
  facade to 0.17 and the hardened and C shim packages to 0.8 together.

## Mnemosyne 0.16.0 cohort - 2026-12-29

### Breaking

- [minor] `mnemosyne_core::MemoryBackend` requires an `unsafe impl`
  with a safety justification for mapping uniqueness, page alignment,
  confirmed release, reservation preservation and capability constants
  (#426). See the trait's safety contract.

### Fixed

- [patch] `BrandedVec::reserve` checks for overflow on zero-sized types.
  `resize` moves the final element correctly (#425).

## Mnemosyne 0.15.0 cohort - 2026-12-26

Publishes `mnemosyne-memory` `0.15.0`, `mnemosyne-memory-core` `0.7.0`,
`mnemosyne-backend` `0.9.0`, `mnemosyne-arena` `0.12.0`,
`mnemosyne-local` `0.12.0`, `mnemosyne-heap` `0.12.0`, `mnemosyne-decay`
`0.8.0`, `mnemosyne-prof` `0.6.0` and `mnemosyne-hardened` `0.6.0` with the
breaking change below. `mnemosyne-c-shim` `0.6.0` changes no API but moves its
core, backend, local and prof requirements to their new lines, so it takes a
minor: a 0.5 patch would let a 0.14 consumer load two allocator copies. Downstream, asclepius's
`tests/allocation_instrument.rs` builds an `AllocationDelta` with `..default()`;
it migrates to `AllocationDelta::default().with_allocations(..)` and the other
setters when it moves to 0.15.

### Breaking
- [minor] `#[non_exhaustive]` on the stats, options and result types that can
  grow, so a later field or variant is a compatible change: core
  `MnemosyneOptions`, `OccupancyLimits`, `SizeClassInfo`; backend
  `BackendMemoryStats`; arena `HugePoolStats`, `SegmentRelease`; local
  `SizeClassOccupancy`, `ThreadAllocatorStats`, `DeallocPath`; heap
  `TierSelection`; decay `DecayInterval`; prof `Sample`; facade `MemoryStats`,
  `AllocationDelta`, `AllocationAttempts`. Fields stay public to read and
  assign; only struct literals, `..base` updates and exhaustive matches outside
  the defining crate stop compiling. Migrate with `Default` plus the new
  `with_*` setters, or with a wildcard match arm.

### Added
- core `MnemosyneOptions` gains `const fn` setters
  `with_max_retained_segments`, `with_purge_cadence` and `with_hugepage_hint`;
  facade `AllocationDelta` and `AllocationAttempts` gain one `with_*` setter per
  field.

### Documented
- core `Route`, `FreedExtent` and arena `AcquiredSegment` stay closed, and
  their docs now say why.

## Mnemosyne 0.14.1 cohort - 2026-12-25

Publishes `mnemosyne-memory-core` `0.6.1`, `mnemosyne-backend` `0.8.1`,
`mnemosyne-arena` `0.11.1` and `mnemosyne-memory` `0.14.1`, which raise their
floors to each other. The other cohort crates are unchanged at their 0.14.0
versions.

- [patch] arena: a large/huge allocation (above 16 KiB) advises huge pages only
  for the 2 MiB chunks its payload fills at least halfway. The whole mapping was
  advised before, so on Linux with transparent huge pages in `madvise` mode each
  such allocation faulted in, zeroed and kept a full 2 MiB page per touched
  chunk. 32 live, written buffers now hold 1.5 MiB instead of 62.3 MiB resident
  at 20 KiB each, 16.4 instead of 64.2 MiB at 512 KiB, and 66.2 instead of
  128.2 MiB at 2 MiB. A payload that ends in a sparse chunk, such as 2 MiB,
  splits its mapping in two, which counts against Linux's `vm.max_map_count`
  (65,530 by default). A cached mapping keeps the advice of the payload it was
  made for.
- [patch] arena: a cached large/huge mapping is reused for any payload that fits
  its actual base address. The size test compared mapping lengths, which include
  2 MiB of worst-case alignment room, so a mapping whose base needed none of it
  was passed over, a new one was mapped, and the cache filled with blocks every
  request walked and rejected. 11000 allocations of 20 to 900 KiB with 100 live
  make 156 `mmap` and 80 `munmap` calls instead of 971 and 891.
- [minor] core: `MemoryBackend` gains the provided methods `allocate_unadvised`
  (defaults to `allocate`) and `advise_huge_pages` (defaults to no advice);
  existing backends compile and behave as before. The Unix `DefaultBackend` and
  `MemoryBackendWrapper` implement both. The arena calls them, so its release
  needs the core and backend releases that carry them as dependency floors.
- [patch] backend: the Unix `munmap`, `madvise` and `mprotect` calls behind
  `deallocate`, `page_reset`, `decommit`, `make_guard` and the huge-page hint
  keep the caller's `errno`. A failed call inside a Rust deallocation could
  replace the value a program was about to read.

## Mnemosyne 0.14.0 cohort - 2026-12-23

Aligns `mnemosyne-memory-core` (`0.6.0`) and dependent cohort crates
(`mnemosyne-memory` `0.14.0`, `mnemosyne-backend` `0.8.0`, `mnemosyne-arena`
`0.11.0`, `mnemosyne-decay` `0.7.0`, `mnemosyne-hardened` `0.5.0`,
`mnemosyne-prof` `0.5.0`, `mnemosyne-local` `0.11.0`, `mnemosyne-heap`
`0.11.0`, `mnemosyne-c-shim` `0.5.0`) with `aequitas` `0.14.0` (#408).

### Breaking
- [minor] Raise `aequitas` from `0.12.0` to `0.14.0` in
  `mnemosyne-memory-core` (`0.5.3` → `0.6.0`), since `Information`, `Byte`,
  and `IntegerUnitError` are publicly re-exported. All dependent cohort crates
  raise their `mnemosyne-core` floor to `0.6.0`. Consumers passing typed
  quantities across this boundary should upgrade their direct Aequitas
  dependency to 0.14 in the same change. The byte-role types and checked
  conversion rules are unchanged.

## Mnemosyne 0.13.6 - 2026-12-23

`mnemosyne-memory` 0.13.6, `mnemosyne-backend` 0.7.3, `mnemosyne-arena`
0.10.5, `mnemosyne-local` 0.10.3, `mnemosyne-prof` 0.4.4 and
`mnemosyne-c-shim` 0.4.2; the facade raises its backend, arena, local and
profiler floors, and local and the C shim raise
their profiler floor. Deprecations only: nothing is removed, and every
deprecated item keeps its value and behaviour. A `#[deprecated]` on a
`pub use` warns no one, so each deprecated re-export is now a deprecated
wrapper (function, constant or type alias) in its place.

- [patch] backend: the five `Cuda*Backend` unit structs derive `Debug`,
  `Default`, `Clone`, `PartialEq`, `Eq` and `Hash` (not `Copy`, which
  changes closure capture), so the facade's
  deprecated same-name constants below still work in patterns.
- [patch] arena: `checked_align_up` (at the crate root and under
  `segment`) is deprecated in favour of
  `mnemosyne_core::align::checked_align_up`, which the arena now calls
  itself; removed in 0.19.0.
- [patch] arena: the `AlignedVec` methods that only repeat a `[T]` method
  reachable through `Deref` are deprecated: `binary_search`,
  `binary_search_by`, `binary_search_by_key`, `contains`, `is_sorted`,
  `starts_with`, `ends_with`, `strip_prefix`, `strip_suffix`, `swap`,
  `rotate_left`, `rotate_right`, `first`, `first_mut`, `last`, `last_mut`,
  `chunks_mut`, `chunks_exact`, `chunks_exact_mut`, `split_at`,
  `split_at_mut`, `sort_unstable_by`, `sort_unstable_by_key`, `fill` and
  `copy_from_slice` (same name, so `v.method(..)` keeps compiling against
  the slice method once 0.19.0 removes them; the slice `strip_prefix` and
  `strip_suffix` are generic over the pattern, so pass a slice such as
  `&other[..]` rather than `&AlignedVec` or `&Vec`), and the
  renamed `sort_unstable_inplace`, `reverse_inplace`, `windows_iter` and
  `chunks_iter` (the note names `sort_unstable`, `reverse`, `windows` and
  `chunks`). `position`, the pointer accessors and every `AlignedBuf` method
  stay: none repeats a slice method exactly.
- [patch] prof: new `test-hooks` feature with
  `test_hooks::reset_profiler_for_testing`; the root
  `reset_profiler_for_testing` is deprecated and leaves the default build in
  0.16.0.
- [patch] local: new `test-hooks` feature (enabling the profiler's) with
  `test_hooks::reset_options_for_testing`; `internal::reset_options_for_testing`
  is deprecated and leaves the default build in 0.16.0. The hidden crate-root
  copies of `do_local_free_internal`, `do_local_free_internal_policy`,
  `free_large_or_huge_raw`, `small_realloc_fits_existing_class`,
  `initialize_allocated_bytes` and `poison_freed_bytes` are deprecated in
  favour of their `internal::` paths. The `tls_slot` re-exports of
  `PolicySlotSelection` and `LocalAllocatorSelector` are documented as
  deprecated (`selector_traits::` or the crate root); stable Rust cannot
  attach `#[deprecated]` to a re-exported trait.
- [patch] C shim: the Rust item `mnemosyne_reset_profiler_for_testing` is
  deprecated; the exported C symbol and its header declaration are unchanged
  in this release.
- [patch] facade: new optional `allocation-attempts` feature with
  `counting::AttemptAllocator` and `counting::measure_attempts`, which count every `alloc`,
  zeroed `alloc` and `realloc` attempt, failed ones included, with the full
  requested bytes of each (#411). Off by default; the existing
  `CountingAllocator` measurements are unchanged.
- [patch] facade: without the `cuda` feature, the `Cuda*Backend` names and
  `is_cuda_available` are deprecated (they cannot back an allocator without
  it; enable `cuda` or use `mnemosyne_backend::...`), and `LEMIRE_DIV_SHIFT`
  is deprecated as a size-class internal (`mnemosyne_core::size_class`).
- [patch] workspace tests, benchmarks and the facade's own paths use the
  replacements, and enable `test-hooks` where they reset global state.

## Mnemosyne 0.13.5 - 2026-12-22

`mnemosyne-memory` 0.13.5, `mnemosyne-memory-core` 0.5.3,
`mnemosyne-arena` 0.10.4, `mnemosyne-local` 0.10.2 and `mnemosyne-prof`
0.4.3; the facade raises its core, arena, local and profiler floors.

- [patch] core and local: page lookups from a runtime index
  (`Page::page_in_segment`, the alloc-count updates, page initialisation,
  realloc and fresh-page selection) use pointer offsets under their existing
  in-range contracts instead of checked `pages[i]` indexing. The arena's
  per-NUMA pools index through a mask that changes no valid node, and the
  cold bin-statistics fallbacks, segment reclaim, stack capture and stack
  interner use guarded lookups. Walking every Mnemosyne function reachable
  from `alloc` and `dealloc` in a full-LTO release build finds no panic
  branch in Mnemosyne's own code (unwinding out of `GlobalAlloc` is
  undefined). What remains is outside it: `std`'s thread-spawn assertions
  when the first allocation starts the decay worker, and, in opt-in
  sampling only, `hashbrown`'s capacity-overflow check and the `backtrace`
  crate's lock.
- [patch] local: the nine double-free and corruption checks on the free,
  per-CPU cache and realloc paths abort through the one cold
  `abort_on_corruption` sink instead of inline `std::process::abort()`
  calls, so each check is a single out-of-line branch and names the
  invariant it guards.
- [patch] local: `usable_size` borrows only the one page header it reads
  instead of the segment's whole `pages` array, which other threads may be
  writing.
- [patch] `Mnemosyne`'s `GlobalAlloc` forwards to
  `MnemosyneAllocator<StandardPolicy>` instead of repeating its body; the
  forwarding inlines away. With the bounds-check change above, a release LTO
  build is 740 bytes smaller and an alloc/free loop is no slower.

## Mnemosyne 0.13.4 - 2026-12-22

`mnemosyne-memory` 0.13.4, `mnemosyne-memory-core` 0.5.2,
`mnemosyne-backend` 0.7.2, `mnemosyne-arena` 0.10.3 and `mnemosyne-c-shim`
0.4.1; the facade raises its core, backend and arena floors.

- [patch] core: new `os` module with the calling thread's `errno`
  (`errno_location`, `errno`, `set_errno`, `ErrnoGuard`) and `os_page_size`,
  which queries the host once and caches the answer. `errno` now also
  reaches DragonFly (whose `__errno_location` the C shim called by the wrong
  name), Solaris, illumos, Haiku, QNX, Cygwin, Emscripten, Fuchsia and Redox.
  On Windows, core now depends on `windows-sys` 0.101 for `GetSystemInfo`.
- [patch] backend, arena and C shim use it in place of their own copies.
  The shim's `valloc`/`pvalloc` no longer call `sysconf` on every request.
  `arena::numa::os_page_size` keeps its signature and forwards to core; it
  now reports `None` for a page size that is not a power of two. The arena
  no longer depends on `windows-sys`.

## Mnemosyne 0.13.3 - 2026-12-22

`mnemosyne-memory` 0.13.3 and `mnemosyne-backend` 0.7.1; the facade raises
its backend floor to the fixed release.

- [patch] backend: the Unix backend takes `mmap`, `munmap`, `madvise`,
  `mprotect`, the `PROT_*`/`MAP_*`/`MADV_*` constants, `EINVAL`, the errno
  location and the `off_t` width from `libc` instead of a hand-written cfg
  table. Targets the table got wrong or missed (Hurd, QNX, VxWorks, riscv32
  glibc's 64-bit `off_t`) now map with their own ABI values. A Linux test
  cross-checks `libc`'s values against the kernel uapi.

## Mnemosyne 0.13.2 - 2026-12-22

`mnemosyne-memory` 0.13.2, `mnemosyne-memory-core` 0.5.1,
`mnemosyne-arena` 0.10.2, `mnemosyne-prof` 0.4.2, `mnemosyne-decay` 0.6.1,
`mnemosyne-local` 0.10.1 and `mnemosyne-heap` 0.10.1; the facade raises its
floors to them. Unwinding out of `GlobalAlloc` is undefined behaviour, so
library code no longer panics on allocator paths:

- [patch] core: `Segment::huge_mapping_suffix_from`'s three invariant checks
  (reached from free and `usable_size`) abort through `abort_on_corruption`.
- [patch] local: the remote-free reclaim slow path aborts on its invariant.
- [patch] decay: a failed worker-thread spawn no longer panics from options
  initialisation inside the first allocation. It clears `SPAWNED` and
  publishes that generation's exit so shutdown waiters do not block, and the
  next cadence change retries; explicit purges still reclaim.
- [patch] prof: stack-interner invariants abort through one cold sink.
- [patch] arena: the `no_std` corruption branches use the shared sink
  instead of `panic!`; `AlignedVec`'s layout failure reports a capacity
  overflow.
- [patch] core: the chunk-registry lookups on the free path borrow one root
  slot and one donor atomic instead of the whole root table and leaf. Native
  code is unchanged; under Miri a free drops from about 100 ms to 8 ms, which
  took the decay fragmentation test from about 490 s to 75 s.
- [patch] `clippy::expect_used` is denied in library code workspace-wide
  (`allow-expect-in-tests` in `clippy.toml`); the remaining sites became
  `unreachable!` for proved invariants or returned errors.

## Mnemosyne 0.13.1 - 2026-12-22

`mnemosyne-memory` 0.13.1, `mnemosyne-arena` 0.10.1 and `mnemosyne-prof`
0.4.1; the facade raises its arena and profiler floors to the fixed releases.

- [patch] **#393**: `AlignedVec::reserve` and `AlignedVec::concat` now panic
  with `"AlignedVec: capacity overflow"` when `len + additional` exceeds
  `usize::MAX`, as `Vec::reserve` does. Saturating previously let a zero-sized
  `T` (admitted by the `bytemuck` blanket `ScratchElement` impl) report success
  and wrap `len` on the next write. The panic is one cold, non-generic function
  shared by every element type.
- [patch] `mnemosyne-prof` rejects in-flight captures, frees and replacement
  retirements across reset before they can touch recycled stack IDs. Scoped
  TLS access prevents a late thread destructor from following a cached
  pointer into destroyed profiler state (#394).

## Mnemosyne 0.13.0 cohort - 2026-12-21

Everything below ships as the 0.13.0 cohort: `mnemosyne-memory` 0.13.0,
`mnemosyne-memory-core` 0.5.0, `mnemosyne-backend` 0.7.0, `mnemosyne-prof`
0.4.0, `mnemosyne-hardened` 0.4.0, `mnemosyne-arena` 0.10.0,
`mnemosyne-decay` 0.6.0, `mnemosyne-local` 0.10.0, `mnemosyne-heap` 0.10.0 and
`mnemosyne-c-shim` 0.4.0 (`mnemosyne-build-util` stays 0.2.1). It was prepared
on `main` as `1.0.0-rc.1`/`rc.2` and never published under those numbers; the
1.0 ladder is [docs/roadmap-1.0.md](docs/roadmap-1.0.md).

### Release

- [minor] Relabelled the unpublished `1.0.0-rc.1` manifests, internal
  requirements, `fuzz/` and benchmark path dependencies, and crate `README.md`
  snippets to the 0.13.0 cohort numbers above.
- [patch] `themis-topology` and `melinoe` are registry dependencies again
  (`0.11.6` and `0.10.2` floors; the git sources and their `deny.toml`
  allowances are gone), `eunomia` floor raised to `0.13.8`, `mnemosyne-arena`
  moved to `windows-sys` `0.101`, and all three lockfiles refreshed to the
  newest compatible releases.

### Breaking

- **#328**: Removed `LocalAllocatorSelector::register_current_allocator_ptr` and
  `TlsProvider::register_current_allocator_ptr`. The safe method accepted a
  bare `ThreadAllocator` pointer that `with_allocator` reinterpreted as a
  `LocalAllocatorSlot`, reading/writing `is_allocating` one byte past the
  allocator (OOB write from safe code). There were no in-repo callers;
  `NightlyTls` also diverged between its owner-token cache and borrowed slot.
- **#305**: `mnemosyne_heap::numa::allocate_interleaved` now returns an owning,
  page-granular `NumaBuffer` (released uniformly via `DefaultBackend::deallocate`
  on drop across all platforms) instead of a raw `NonNull<u8>`, and on Linux
  propagates `mbind(MPOL_INTERLEAVE)` failures as `NumaError::Syscall`.

### Added

- **#306**: Adopted `aequitas 0.12.0` in `mnemosyne-core` with lossless,
  checked `Information<usize|u64>` (`Byte`) interoperability across
  `BlockBytes`, `RequestedBytes`, `HugeMappingBytes`, `SampleInterval`,
  `SampleWeight`, `ReclaimedBytes`, and `FreedExtent`, plus typed
  `SEGMENT_INFORMATION`, `ALLOC_PAGE_INFORMATION`, `OS_PAGE_INFORMATION`,
  `MAX_SMALL_ALLOC_INFORMATION`, and `MIN_BLOCK_INFORMATION` constants.
  Internal `#[repr(transparent)]` payloads remain exact byte integers to keep
  zero hot-path cost and full `usize` range (including `wasm32`).

### Fixed

- **#392**: Added `ErrnoGuard` in `mnemosyne-c-shim` (factored `errno_ptr()` /
  `get_errno()`) so `posix_memalign` and `free` (including `free_sized` and
  `free_aligned_sized`) preserve `errno` across cold syscall paths.
- **#391**: Fixed `mnemosyne-backend` Unix `MAP_ANON` constants for
  Solaris/illumos (`0x100`), Linux MIPS (`0x800`), AIX (`0x10`), and Haiku
  (`0x08`) and `MmapOffset = i64` on Haiku and Linux x32; unified Linux
  `MADV_FREE` probing in `try_linux_madv_free` so the initial probe records
  `purged_bytes` and only `EINVAL` disables `MADV_FREE_SUPPORTED`.
- **#386**: Stored exact exclusive mapping `ends` in a SoA `#[repr(C)]` registry
  `Leaf` (`LEAF_BYTES` = 128 KiB on 64-bit, 16 KiB on 32-bit; `ends` `Relaxed`
  before `donors` `Release` on register, inverse on unregister) and added
  `registry::is_registered_addr`, delegating both `mnemosyne-c-shim`'s
  `is_owned_ptr` and `mnemosyne-heap`'s `is_allocated_block` so trailing slack
  in non-2 MiB-multiple mappings is no longer admitted as owned.
- **#385**: Moved `NodeHugeBucket`'s per-band `retained_bytes` counter inside
  `TaggedStackState` under `mutation_lock` (eliminating unlocked `pop`/`purge`
  underflow races and removing 128 B/bucket of padding), ordered `try_push`
  node total increments before `bucket.push`, and re-pushed segments in
  `GlobalHugePool::purge_counted` when `mapping::unmap` returns `false` instead
  of leaking live mappings.
- **#383**: Checked `HardenedPolicy` backward-edge double-free canaries before
  poisoning (`0xDE`) and rewrote the canary after poisoning across
  `classified.rs`, `free/internal.rs`, `realloc.rs`, `commit_in_place_free`, and
  `RawHeap::free_owned`; gated `cookie_for_dynamic` strictly on segment
  encryption; guarded `page_alloc_count == 0` and `secondary_free` head
  equality on `RawHeap::free_owned` and `do_local_free_internal_raw`; checked
  `list_state != 2` on `RawHeap::free_owned` and `thread_realloc` in-place
  fast paths so full pages re-evaluate `DELAY_PAGE_WAKE` and wake properly;
  and dispatched `RawHeap::free_owned` to
  `do_local_free_internal_policy::<P, B>` instead of hardcoding
  `StandardPolicy`.
- **#384**: Fixed Windows x86-64 cross-policy `thread_realloc` dispatch when an
  unencrypted segment is reallocated under `HardenedPolicy` (dispatching on the
  segment's owning policy across `alloc_class`, `commit_in_place_free`, and
  `do_local_free_internal_policy`), and replaced recursive full-orphan fallback
  in `get_new_page_dynamic` with an iterative `while` loop.
- **#380**: Avoided constructing `&T` over potentially uninitialized or poisoned
  storage in `Heap::free_uninit` and `Heap::realloc` by checking ownership via
  `mapping_donor(ptr.addr())` instead of `core::mem::size_of_val(&*ptr)`.
- **#381**: Replaced wrapping `addr + block_size` in
  `mnemosyne_core::types::page::assert_block_in_page` with checked
  `block_in_page`, and routed `mnemosyne_core::route::classify` through
  `checked_align_up` so `usize::MAX` with `align > MIN_BLOCK_SIZE` routes to
  `Route::Huge` without overflowing.
- **#382**: Added `ios`, `tvos`, `watchos`, `visionos`, and `dragonfly` to the
  Unix `MAP_ANON = 0x1000` constant guard and replaced `mmap`'s `offset: isize`
  with a target-accurate `MmapOffset` (`i64` on 64-bit, Apple, BSDs, and 32-bit
  Linux musl).

- **#375**: Guarded `std::thread_local!` bootstrap and teardown in
  `mnemosyne-local` (`LocalAllocatorSlot` and `ThreadBinStats`) with a
  non-`Drop` `TLS_INIT_ACTIVE` flag, `try_with` teardown checks, a slot
  `clear_cache` hook for `CachedCellTls`, and direct atomic telemetry fallback,
  fixing the `LD_PRELOAD` stack-overflow `SIGSEGV` caused by glibc's
  `__cxa_thread_atexit_impl -> calloc` recursion.
- **#305**: `bind_to_node` now validates OS page alignment
  (`NumaError::Unaligned`) with corrected `mbind(2)` documentation,
  `allocate_interleaved` applies `mbind(MPOL_INTERLEAVE)` to page-aligned
  mappings (with page-rounded Windows `VirtualAllocExNuma` chunks), and
  `TieredHeap` serves non-zero `PlacementHint::Numa` allocations from
  dedicated page-granular mappings across `alloc`, `realloc`, and `free`
  (sharing `mnemosyne_arena::numa::os_page_size` and keeping `TieredBlock`
  at `32 B` on 64-bit targets).
- **#301**: `mnemosyne-c-shim` now exports `memalign`, `valloc`, `pvalloc`,
  `reallocarray`, `free_sized`, and `free_aligned_sized`, sets `errno`
  (`ENOMEM`/`EINVAL`) on every failure path (leaving `errno` untouched for
  `posix_memalign`), accepts non-multiple `aligned_alloc` sizes for
  glibc/jemalloc/mimalloc/musl parity, and guards `free`/`realloc`/
  `malloc_usable_size` against unregistered foreign pointers via the ADR 0012
  chunk registry.
- **#307**: `mnemosyne-core::os_tls` now uses `libc::pthread_key_t` and the
  `libc` pthread TLS FFI on Unix (with `OsTlsKey = usize` / `AtomicOsTlsKey =
  AtomicUsize` and a compile-time width assertion), preventing the 4-byte stack
  overrun on 64-bit `pthread_key_t` targets such as macOS/iOS. Added an
  `x86_64-apple-darwin` CI compile check for `mnemosyne-memory-core`,
  `mnemosyne-prof`, and `mnemosyne-local --no-default-features`.
- **#302**: Tracked decommitted huge-mapping tail bytes on `Segment`
  (`huge_decommitted_tail_bytes`), excluded them from
  `huge_mapping_suffix_from` / `usable_size` / in-place `realloc` / free-time
  poisoning, added `MemoryBackend::commit` (`VirtualAlloc(MEM_COMMIT)` on
  Windows, zero-syscall on Unix) to re-commit before writing metadata on cache
  hit, and aligned `RawHeap::alloc_large_or_huge_init` with
  `P::ENABLE_POISONING`.
- **#298**: Removed the dead `u32`-truncating `pages[0].alloc_count` write in
  `allocate_large_or_huge` (leaving `Segment::requested_bytes` and
  `Segment::huge_mapping_bytes` as the sole lossless sources), updated stale
  page-0 comments, and added 64-bit `4 GiB` / exact `2^32`-multiple regression
  tests.
- **#299**: Simplified the redundant non-small shrink guard in
  `realloc_can_reuse` (after `new_route.is_small()` rejects cross-path shrinks)
  and added regression tests for `20_000 -> 10_000` (alignments `1` and `64`)
  and over-aligned small shrinks across `StandardPolicy`, `SecurePolicy`,
  `HardenedPolicy`, and `Heap`.
- **#303**: Weighted Poisson heap samples by the Horvitz–Thompson estimator
  `s / (1 - exp(-s / T))` using the interval `T` active at sample time (keeping
  exact raw byte sizes in leak-detector mode and preserving `Sample` at
  `2 * size_of::<usize>()`), and seeded each thread's sampler RNG via
  `splitmix64` of an atomic counter and its TLS cell address.
- **#325**: Replaced `TestLock::lock()` with poison-recovering
  `TestLock::acquire()`, flushed `bin_stats` and reclaimed initialized TLS
  allocator slots inside `TestLockGuard::drop` while holding the lock,
  serialized the remaining unlocked `mnemosyne-local` unit tests under
  `TEST_LOCK`, tightened `reclaim_returns_an_emptied_segment_to_the_pool`'s
  measurement window, and fixed `global_alloc_tests::stats` (`test_purge`
  concurrent TLS-teardown race + `lock_test()` poison recovery).

### Changed (CI and cleanup)

- **Wave M4a–M4b (`#362`–`#363`)**: added hosted CI linting/testing and README
  docs for the opt-in default-OFF `cuda` feature (`~270 KiB` `.bss`, 10 TLS
  slots/thread, 5 CUDA decay sweeps, and 80% `TieredHeap` stack footprint
  removed by default), extracted `scratch/aligned_buf/tests.rs` (`mod.rs` 63
  LOC / ~13 body lines), eliminated 22 bare pointer casts via `.cast()`, and
  dropped an `unsafe` block in `BrandedVec::from_boxed_slice`.
- **Qualification status (Linux/CI)**: zero files `> 500` LOC under
  `crates/`, zero non-test `Ordering::SeqCst`, `scripts/safety_ratchet.py`
  `0/0`, `wasm32-unknown-unknown` compilation checks across 7 crates, and
  hosted Miri SB/TB, Loom, TSan, ASan, and native `aarch64` suites green.

### External blockers before 1.0.0

- `melinoe`, `themis-topology` and `aequitas` types in the public API (see
  the roadmap's 0.18.0).
- Native Windows and Apple hardware sign-off receipts.
- Upstream `rust-lang/miri#2686` (`MN-LOCAL-MIRI-UB`, Stacked Borrows on the
  `GlobalAlloc` facade).

### Breaking (cohort)

- [minor] `mnemosyne-memory` 0.13.0, `mnemosyne-memory-core` 0.5.0,
  `mnemosyne-backend` 0.7.0, `mnemosyne-prof` 0.4.0, `mnemosyne-hardened` 0.4.0,
  `mnemosyne-arena` 0.10.0, `mnemosyne-decay` 0.6.0, `mnemosyne-local` 0.10.0,
  `mnemosyne-heap` 0.10.0, and `mnemosyne-c-shim` 0.4.0 (opens the 0.13.0
  breaking cohort; `mnemosyne-build-util` stays 0.2.1):
  - **Drop legacy `mnemosyne-core-03` compat shim (M3d)**: removed
    `mnemosyne-backend`'s dual `mnemosyne-memory-core 0.3.1` `MemoryBackend`
    implementations, `src/compat.rs`, `tests/compat.rs`, and the obsolete
    `backend-compat.yml` workflow (`mnemosyne-backend 0.6.2`, the last published
    `0.6.x` release, keeps the core `0.3` compat shim).
  - **Cache-line / sector-isolated layout (M2c)**: `Page` is now
    `#[repr(C, align(64))]` and `Segment` is `#[repr(C, align(128))]` with
    `SectorPad` isolating metadata regions (changes `#[repr(C)]` layout/ABI).
  - **Drop dead `fast_path_cache` (M3c)**: removed dead
    `mnemosyne-local::fast_path_cache` module and re-exports.
  - **Feature-gate CUDA pools & TLS (M3f-2)**: gated CUDA `HasSegmentPool`
    global statics (`~270 KiB` `.bss`), `decay_step` CUDA sweeps, 10
    per-thread CUDA TLS slots, and `TieredHeap` CUDA sub-heaps (`4,760 B ->
    952 B`, −`3,808 B` / 80% stack footprint on 64-bit) behind an opt-in
    default-OFF `cuda` Cargo feature across `mnemosyne-arena`,
    `mnemosyne-decay`, `mnemosyne-local`, `mnemosyne-heap`, and
    `mnemosyne-memory` (`mnemosyne-backend` ZST types and `TierSelection`
    vocabulary remain unconditionally exported).

### Changed

- [minor] Consolidated `checked_align_up` and `Xorshift64` PRNG into
  `mnemosyne-memory-core` (`align` / `prng`, M3a), unified Linux `SYS_mbind`
  and 1024-node `Nodemask` in `mnemosyne-arena/src/numa.rs` (M3b), pruned the
  unused Linux `libc` dependency from `mnemosyne-heap`, simplified
  `backends/unix.rs` `map_pages`/`hint_hugepage`, and removed redundant
  `mnemosyne-memory-core@0.4` disambiguators from `ci.yml`.
- [minor] Backed `Align` with `NonZeroUsize` (`as_non_zero`) and `Xorshift64`
  with `NonZeroU64` (`DEFAULT_SEED_NON_ZERO`, `from_non_zero`,
  `state_non_zero`) with compile-time `Option<T>` niche assertions (M3e-2),
  switched `mnemosyne-prof`'s sampler TLS to `Cell<Xorshift64>` (dropping the
  unreachable zero-seed `SystemTime` fallback and bare `as u64` cast), and
  synced 8 crate `README.md` dependency snippets to the `0.13.0` cohort.

### Changed (planned as 0.12.x patches, never published; ships in 0.13.0)

- [patch] `mnemosyne-memory` 0.12.1, `mnemosyne-memory-core` 0.4.1,
  `mnemosyne-prof` 0.3.1, `mnemosyne-backend` 0.6.3, `mnemosyne-arena` 0.9.1,
  `mnemosyne-local` 0.9.1, and `mnemosyne-heap` 0.9.1 (all 7/7 pass
  `cargo-semver-checks` 202/202 against their previous tags; unmodified crates
  stay at their published versions).
  - **ADR 0012 provenance registry**: chunk registry in
    `mnemosyne-memory-core`, mapping registration in `mnemosyne-arena`,
    whole-block free checks and single-lookup remote frees in
    `mnemosyne-local`, and hosted Tree Borrows Miri coverage for
    `global_alloc_tests`.
  - **Profiling & bounds hardening**: provenance-preserving `FramePtr` in
    `mnemosyne-prof` (Miri SB/TB enabled), single-word `FREE_WORK_STATE`
    eviction gate, `MAX_ALLOC_SIZE_LIMIT` enforcement, and symmetric
    `FullToActive` re-entrancy guard.
  - **Hot-path performance (M2a/M2b)**: cache-line-padded `bin_stats`
    counters with batched `requested_bytes` (`65 -> 2` `LOCK XADD` per 64
    allocations), cached `Page::size_class` on the free path, `!encrypted`
    cookie fast path, and `u32` `page_alloc_count` (removing 3 bare `as` casts).
  - **Architecture cleanup**: moved `pool.rs`, `cuda.rs`, and `page.rs`
    bodies into cohesive child modules (`MN-MODULE-ROOT-BODIES`), and consolidated
    huge-pool concurrency tests under `src/segment/tests_huge_pool/`.

## Mnemosyne 0.12.0 cohort - 2026-12-17

### Breaking

- [minor] `mnemosyne-memory-core` 0.4.0, `mnemosyne-arena` 0.9.0,
  `mnemosyne-local` 0.9.0, `mnemosyne-heap` 0.9.0, `mnemosyne-decay` 0.5.0,
  `mnemosyne-prof` 0.3.0, `mnemosyne-hardened` 0.3.0, and `mnemosyne-memory`
  0.12.0. Domain newtypes replace the raw integers behind #306:
  `BlockBytes` / `RequestedBytes` / `HugeMappingBytes` / `SampleInterval` /
  `SampleWeight` / `ReclaimedBytes` (integer payloads until
  [aequitas#223](https://github.com/ryancinsight/aequitas/issues/223)),
  `Route` + `SizeClass`, `themis::NumaNodeId` on the segment header and the
  huge-pool free path, a tagged `SegmentOwner` (pointer and thread id no
  longer alias), and `Duration` for the purge cadence (`MnemosyneOptions::purge_cadence`,
  `DecayInterval`). `PAGE_SIZE` is `ALLOC_PAGE_BYTES`; `OS_PAGE_BYTES` is the
  native page. `Align` stands in for unstable `core::mem::Alignment`.
  `mnemosyne-c-shim` 0.3.5 keeps its public ABI. The shim uses
  `MIN_BLOCK_SIZE` for `MALLOC_ALIGN` and takes errno values from `libc`.
- Downstream crates that name `MnemosyneOptions`, `SegmentOwner`,
  `enable_profiling`, `on_alloc` / `on_free`, `Segment::numa_node`, or
  `PAGE_SIZE` need a matching update. In this workspace that is every
  Mnemosyne crate. Outside it, any consumer of `mnemosyne-memory` 0.11,
  `mnemosyne-memory-core` 0.3, `mnemosyne-arena` 0.8, `mnemosyne-local` 0.8,
  `mnemosyne-heap` 0.8, `mnemosyne-decay` 0.4, or `mnemosyne-prof` 0.2
  (Moirai's loom job links the core crate) must move to these versions
  together.

### Fixed

- [patch] `mnemosyne-backend` 0.6.2 restores the `MemoryBackend` implementation
  required by memory-core 0.3 users (including arena 0.7 and 0.8) while
  retaining the 0.4 implementation for arena 0.9. Backend 0.6.1 changed the
  trait identity within a compatible Cargo version range, breaking fresh
  resolutions of older consumers ([Métis #700](https://github.com/ryancinsight/metis/issues/700)).
  Both implementations use the same mapping and release code. Each core's
  Linux huge-page preference applies to its own calls.

- [patch] `mnemosyne-memory-core` 0.3.1 names its model-checking cfg
  `mnemosyne_loom` instead of `loom`. `RUSTFLAGS` applies to every crate in a
  build, so a consumer running its own loom models with `--cfg loom` (Moirai's
  `Loom channel models` job) switched this crate onto loom's atomics without
  `loom` in its dependency graph and failed to compile (`E0433`). Since the
  Loom isolation of bd148a5 only the `verification/loom` workspace has `loom`,
  so the cfg it sets must be private to it.

### Changed

- Scratch tests: `ScratchBank::release`/`reset` gain direct tests and the growth
  and reclaimed-capacity assertions are tightened, so each of the four named
  mutants fails its test (closes MN-SCRATCH-TEST-STRENGTH).

## Eunomia 0.13 cohort (Memory 0.11.0, Arena 0.8.0) - 2026-12-14

### Breaking

- [major] `mnemosyne-arena` advances to 0.8.0 and `mnemosyne-memory` to 0.11.0:
  the workspace requires Eunomia `0.13.0` with no compatibility range, so the
  `eunomia` feature's `ScratchElement` impls for `eunomia::Complex<f32>` and
  `eunomia::Complex<f64>` (and their re-export through Memory's scratch module)
  name the 0.13 datatype provider. Eunomia 0.13's breaking changes (real-only
  `Complex<T>` components, zero-divisor panics on `I8`/`I16`/`I32`, saturating
  signed `abs`, `AbsoluteTolerance::ZERO_TOLERANCE`) need no source change here:
  Mnemosyne uses only `Complex<f32>`/`Complex<f64>` as plain storage.
- [major] `mnemosyne-local` and `mnemosyne-heap` advance to 0.8.0. Their public
  bounds name the arena `HasSegmentPool` trait, whose identity moves with Arena
  0.8; leaving them on Arena 0.7 would link two segment-pool registries.
- [major] `mnemosyne-decay` advances to 0.4.0. Its public API names no arena
  type, but `decay_step` drains the segment and orphan pools keyed by Arena's
  `HasSegmentPool`. As a 0.3.x patch it would satisfy the published
  `mnemosyne-local` 0.7's `^0.3.3` requirement while draining Arena 0.8 pools
  that Local 0.7 never fills, so segments would silently never be reclaimed.
  Earlier 0.3.x patches crossed Arena minors the same way; this ends that.
- Consumers advance those minor lines together; no compatibility aliases are
  added.

### Changed

- [patch] `mnemosyne-c-shim` advances to 0.3.4 for its updated internal
  dependency edges. It exposes only the C ABI, which is unchanged.

### Fixed

- The `dealloc-probe` instrumentation tests serialize on one lock. The probe
  counters are process-global, so under `cargo test --all-features` libtest's
  parallel threads interleaved one test's `reset()` and alloc/free pairs with
  another's reads, failing intermittently with counts such as 257 for 256 or
  135 for 1. nextest's process-per-test isolation hid the race in CI.
- The arena's tail- and header-guard tests serialize on one lock for the same
  reason: with both segment guard features on, each test's reset of the
  process-global guard recorder could land inside the other's record window,
  failing `fresh_segment_installs_header_guard_in_page_0` intermittently.

## Arena 0.7.2 and Memory 0.10.2

### Changed

- [patch] Extend the existing Eunomia requirement through 0.12. The Atlas
  workspace lock selects Eunomia 0.12.1 from crates.io.
- [patch] Memory requires Arena 0.7.2 for its shared scratch-buffer contract.
  The `eunomia` feature accepts complex values from the client's selected
  Eunomia version.

## Eunomia 0.11 compatibility (Memory 0.10.1, Arena 0.7.1) - 2026-10-19

### Changed

- [patch] arena 0.7.1 / memory 0.10.1: admit Eunomia `>=0.10.0, <0.12.0`
  through one canonical Git edge while retaining the published 0.10 source lock.
- Validate the provider boundary against published 0.10 and reviewed combined
  0.11 sources. This workspace does not activate the provider's optional
  NumPy/PyO3 0.30 boundary and does not claim 0.29 Python compatibility.
- Require the compatible internal libraries (arena0.7.1) so normalized
  packages cannot admit old components with a conflicting public scalar identity.
- Preserve all Rust implementations, tests, features, workflows, native deadlines
  and external committed lock records. Final-head required Miri/CI, review,
  package/API gates and publication receipts remain required before closure.

## Eunomia 0.10 cohort - 2026-10-15

### Breaking

- `mnemosyne-arena`, `mnemosyne-local` and `mnemosyne-heap` advance to 0.7.0;
  `mnemosyne-memory` advances to 0.10.0. Eunomia marker types and the public
  arena `HasSegmentPool` bounds share the 0.10 datatype provider identity.
- Consumers advance those minor lines together. Enable the existing `eunomia`
  feature where typed buffers are required; no compatibility aliases are added.

### Changed

- `mnemosyne-decay` and `mnemosyne-c-shim` advance to 0.3.3 for their updated
  internal arena/local dependency edges. Their public non-arena interfaces and
  the C ABI remain unchanged. Other package versions, production behavior,
  fixtures, default allocator behavior and verification limits are preserved.
- The ordinary native allocation-counting isolation test uses allocation-free
  atomic coordination instead of platform Barrier waits that can allocate in
  its measured window. Its worker payload and every assertion are preserved;
  unchanged main reproduces the original failure.
- Compile the scratch-implementation macro only when its non-bytemuck invocation
  is selected, and render a Windows-only TLS function name without a broken
  macOS rustdoc link. No allocator implementation changes.
- [patch] Correct optional segment guards for native OS pages: requests cover
  whole pages, header guards exclude live metadata, and slack decommit excludes
  the complete tail guard. The public 4096-byte minima and backend trait stay.
  Real 16-KiB macOS now confirms two guards; the original telemetry assertion
  passes. Address/decommit fixtures enforce alignment and exact remaining slack.
- Select current Themis/Melinoe sources without older-version fallbacks. See
  [ADR 0013](docs/adr/0013-eunomia-010-cohort.md). Required Miri/publication are
  authorized after exact-head gates/reviews; PR #237 publishes from b7e0e1e
  after all final-head required CI/API/package checks pass. All six registry
  archive checksums/source identities are verified. Held work remains untouched.


## Earlier changes, shipped in releases up to Memory 0.12.0

### Changed

- [patch] The Eunomia requirement widens to `>=0.10.0, <0.13.0`, admitting the published Eunomia 0.12 provider line while retaining the 0.10 and 0.11 lines. No numeric, dimensional or API behavior changes.


### Added

- A new book chapter, [Guard Pages](docs/book/guard_pages.md), documents the
  `MemoryBackend::make_guard` seam, the per-backend `SUPPORTS_MAKE_GUARD`
  support matrix, and the arena's opt-in `segment-tail-guards` /
  `segment-header-guards` consumer features — content the ten-chapter book
  closure left out. Cross-linked from the Hardened and Secure Policies and
  Segment Lifecycle chapters; `SUMMARY.md` gained a nested entry under
  chapter 8.

- `allocate_segment` now recovers from a first OS allocation failure by
  purging every retained free segment back to the OS and retrying the
  mapping once, bounded to one purge and one retry. This covers the
  working-set-spike scenario where the retained pool holds address space
  the OS temporarily needs elsewhere. The attempt and its outcome are
  observable through two new counters, `ArenaMemoryStats::oom_retries` and
  `oom_retry_successes` (and the matching `SegmentPoolStats` fields),
  following the crate's existing counter-based telemetry convention rather
  than adding a tracing dependency to a `no_std`-capable crate
  (MN-STALE-BRANCH-INVENTORY-2026-09-09).

  `cargo-semver-checks` (informational gate) flags the two new fields as a
  major-class break, since `ArenaMemoryStats`/`SegmentPoolStats` were
  exhaustively constructible. Marked both `#[non_exhaustive]` in the same
  change — they are snapshot types returned by an API function, never
  constructed by callers, and have already gained fields three times, so
  the attribute forecloses this recurring on the next addition too — but
  the transition itself remains a semver-relevant change for
  `mnemosyne-arena`'s next version bump (currently `0.4.0`).

- Session 12: P-elimination from `#[cold]`/`#[inline(never)]` functions + cross-crate SSOT.
  411/411 tests pass; safety ratchet at 0.

  **`acquire_policy_compatible_segment<P,B>` → `<B>(enable_encryption: bool)`**
  `#[inline(never)]` function used P only for `P::ENABLE_FREE_LIST_ENCRYPTION`.
  3P×N binary copies → N.

  **`free_large_or_huge_raw<B>` SSOT across crates**
  The "recover segment + optionally poison + deallocate_large_or_huge" 5-line
  sequence existed independently in `classified.rs` (mnemosyne-local) and
  `raw_heap/free.rs` (mnemosyne-heap). Extracted `pub free_large_or_huge_raw<B>`
  into `free_helpers.rs`, re-exported through `internal.rs`. Deleted the
  per-heap-crate standalone `free_large_or_huge<B>`.

  **`validation.rs`: non-generic `init_bytes` / `poison_bytes` workers**
  `initialize_allocated_bytes<P>` and `poison_freed_bytes<P>` were 3-5 line
  functions using P::ZERO_INITIALIZE / ENABLE_POISONING / POISON_*_BYTE.
  Extracted `pub(crate) init_bytes` and `poison_bytes` non-generic workers;
  the `<P>` wrappers become 1-line thin shells. SecurePolicy and HardenedPolicy
  share the same (zero_init=true, poison=true) instantiation.

  **`allocate_large_or_huge_initialized<P,B>` → `<B>`**
  Converted to non-P by passing P::consts as plain bool args. Those 3 inlined
  calls inside `thread_alloc_cold<P,B>` now produce identical code for
  SecurePolicy and HardenedPolicy, improving ICF.

  **`realloc_delta_init` non-generic SSOT**
  Extracted the 20-line `can_reuse` branch of `thread_realloc<P,B>` (grow
  initialization + shrink poisoning) into a non-generic helper using the
  `init_bytes`/`poison_bytes` workers.

- Session 11: Complete elimination of phantom-brand ZST wrapper layers (page-lists + owned-segments).
  411/411 tests pass; safety ratchet at 0.

  **Full `PageListToken<'id,B>` / `BrandedPage<'id>` infrastructure removed**
  (page/lists.rs, transitions.rs, free/internal.rs, segment/reclaim.rs, list_tests.rs):
  All 9 `with_page_list_token::<B,_>` closures in `transitions.rs` and 2 more in
  `free/internal.rs` + `reclaim.rs` replaced with direct calls to the non-generic raw
  helpers (`push_page_front_raw`, `unlink_page_from_list_raw`, `move_page_raw`).
  The entire `PageListToken`/`BrandedPage`/`with_page_list_token`/`push_page_front`/
  `unlink_page_from_list`/`move_page_between_lists_branded` branded API (6 generic items)
  deleted. Tests updated to exercise `unlink_page_from_list_raw` directly.

  **Full `OwnedSegmentToken<'id,B>` / `BrandedSegment<'id>` infrastructure removed**
  (segment/ownership.rs):
  Both `with_owned_segment_token` closures replaced with direct raw calls.
  The entire `OwnedSegmentToken`/`BrandedSegment`/`with_owned_segment_token`/
  `push_owned_segment_front`/`unlink_owned_segment_from_list` branded API deleted.

  **`push_owned_segment<P>` body split** (segment/ownership.rs):
  ~25-line ownership-stamp + list-push extracted into non-`<P>` `push_owned_segment_core`.
  P-generic wrapper reduced to a 2-line thin shell.

  **`page_init_random` DRY extraction** (routing/cold.rs):
  3× identical `if P::RANDOMIZE_ALLOCATION { rng ^ ptr ^ class_hash } else { 0 }` formula
  extracted as `page_init_random(&mut self, randomize: bool, ptr: u64, class) -> u64`.

- Five de-monomorphization / zero-cost abstraction consolidations (session 9-10).
  All unsafe-doc ratchet at 0; >258 tests pass:

  **Phantom-brand ZST de-B-monomorphization** (page/lists.rs, segment/ownership.rs):
  `push_page_front<B>`, `unlink_page_from_list<B>`, `move_page_between_lists_branded<B>`,
  `push_owned_segment_front<B>`, `unlink_owned_segment_from_list<B>` carried `B` only
  in `PageListToken<'id,B>` / `OwnedSegmentToken<'id,B>` — both ZST phantom brands.
  Every `token.page()` / `token.segment()` call reduces to the identity on the
  raw pointer; function bodies were IDENTICAL for all B values. Extracted five
  non-generic raw helpers (compile once each) with thin branded facades.
  Effect: ~5 functions × 6+ backends → 5 functions × 1 copy.

  **TLS trait SSOT** (tls/traits.rs, stable.rs, native.rs):
  - `TlsSlotAccess::slot_access_armed` / `slot_access_unguarded` (provided methods):
    `get_slot_standard + arm_thread_exit + with_allocator` pattern extracted from 6 sites.
  - `TlsProvider::get_allocator_ptr_raw` default impl: removes explicit override from
    `StandardTls` where it was identical to `get_allocator_ptr`.

  **`read_teb_self` SSOT** (os_helpers.rs, prof/tls/os_key.rs):
  Windows `gs:[0x30]` TEB self-pointer asm appeared 4× across 2 crates → private helper.

  **Three de-monomorphization consolidations** (core, local, arena):
  - `try_pop_bump_block<P>` → non-generic free fn (zero P:: in body).
  - `resolve_huge_dealloc_segment` non-B extraction from `deallocate_large_or_huge<B>`.
  - SAFETY comment fix for cfg-gated `push_owned_segment` blocks.

  **SSOT helpers extracted across earlier sessions** (reclaim_and_record,
  purge_segment_pool delegation, assert_block_in_page, sum_counter,
  resolve_owner_slot, BorrowGuard, realloc_can_reuse, slot_access_armed/unguarded,
  reclaim_thread_free_for_policy phantom-P removal, defrag-chain phantom-P removal,
  reclaim_and_record, purge_segment_pool delegation, push_owned_segment cfg dedup).

- Two further SRP splits, no public API change, unsafe-doc ratchet held at 0:
  - `mnemosyne-local/src/local_alloc/routing.rs` (442 L) → directory module
    `routing/{mod.rs (71 L), cold.rs}` — split by allocation temperature:
    `mod.rs` owns the `alloc_class<P>` hot dispatch that serves the active-page
    fast path; `cold.rs` owns `alloc_cold<P>` (page-full reclaim/move/search
    loop), `get_new_page<P>` (empty-list / current-segment / orphan-adopt page
    acquisition), and `acquire_policy_compatible_segment<P,B>` (mode-filtered
    segment pop with inline orphan deferral). All 14 unsafe blocks in `cold.rs`
    carry `// SAFETY:` comments; several were added or repositioned after the
    split moved them past the 14-line scanner proximity window.
  - `mnemosyne-heap/src/brand.rs` (320 L) → `brand/{mod.rs (107 L),
    branded_cell.rs (248 L)}` — `BrandedCell<'brand, T>` (GhostCell-style
    interior mutability + borrow/borrow_mut/borrow_mut_2/borrow_mut_3 +
    Send/Sync/Debug/PartialEq/Hash) extracted into a focused sibling module;
    `mod.rs` keeps `BrandedBlock<'brand, T>` and the melinoe re-exports.

- Two parallel SRP splits, no public API change, unsafe-doc ratchet held at 0:
  - `mnemosyne-arena/src/scratch/aligned_vec/traits.rs` (359 L → 106 L) —
    new sibling files in the existing directory module: `iter.rs` (IntoIter
    struct + all iterator impls + IntoIterator for owned/&/&mut), `convert.rs`
    (From/AsRef/AsMut/Borrow/BorrowMut/Box/Vec/slice conversions +
    FromIterator/Extend), and `AlignedVec<u8>` string ops moved to `bytes.rs`
    (fmt::Write, Display, From<&str>, push_str/as_str/to_string_lossy).
  - `mnemosyne-core/src/size_class/mod.rs` (358 L → 218 L) + new `tables.rs`
    (140 L) — extract the SSOT compile-time data and O(1) accessors: all four
    lookup tables (CLASS_TO_SIZE, CLASS_TO_MAX_BLOCKS, CLASS_TO_DIV_MULT,
    SIZE_TO_CLASS), LEMIRE_DIV_SHIFT, class_to_size, class_to_max_blocks,
    block_index_in_page, structural const assertions. mod.rs now owns only the
    query functions and tests; `pub mod tables` re-exports keep public paths
    unchanged.

- Three further deep vertical module splits enforcing SRP/SoC on
  mixed-concern files, with no public API change (all workspace tests pass,
  undocumented-unsafe ratchet held at 0):
  - `mnemosyne-core/src/types/segment/mod.rs` (531 L, directory module) —
    three new sibling submodules added: `location.rs` (`locate_segment` /
    `locate_page` free functions), `freelist.rs` (cookie derivation,
    mode validation, encryption-flag read), `access.rs` (ownership and
    current-slicing raw-pointer accessors). `ownership.rs` unchanged.
    `mod.rs` reduced to ~270 L of struct shape + `Send/Sync` + lifecycle
    methods. All public paths via `types.rs` re-exports unchanged.
  - `mnemosyne-arena/src/scratch/pool.rs` (427 L) → directory module
    `pool/{mod, borrow, manage, query}.rs` — `borrow.rs` owns the
    PROVISION-generic `borrow_slot`, the safe and unsafe borrow entry
    points; `manage.rs` owns `release`, `reset`, `prewarm`, `preload`,
    `shrink_all_slots`; `query.rs` owns the Cell-mirror read-only
    accessors; `mod.rs` the struct, `MAX_POOL_SLOTS`, and constructors.
  - `mnemosyne-arena/src/segment/pool/huge_pool.rs` (427 L) →
    `huge_pool/{mod, bucket, push, pop, stats, purge}.rs` — `bucket.rs` owns
    the SSOT size-to-bucket geometry and over-provision cap; `push`/`pop`
    carry admission and local-first stealing retrieval; `stats` the advisory
    counters/snapshot; `purge` the OS reclamation; `mod.rs` the struct,
    budget constants, and `new`. The bucket-geometry SSOT is re-exported so
    `pool::huge_pool::*` paths keep resolving.
  - `mnemosyne-backend/src/recorders.rs` (358 L) → `recorders/{mod, stats}.rs`
    — `stats.rs` owns the atomic counters, `BackendMemoryStats` snapshot,
    recorder functions, and their tests; `mod.rs` is a thin public-API wrapper
    that cfg-gates the linux-only `record_hugepage_hint`/`record_purge_only`.
  - `mnemosyne-heap/src/raw_heap.rs` (431 L) →
    `raw_heap/{mod, alloc, free, realloc}.rs` — split `RawHeap<P,B>` by
    allocation lifecycle: `alloc` (fast route + large/huge fallback), `free`
    (free-list return + large/huge release helpers), `realloc` (grow/shrink
    dispatch + in-place reuse), `mod` (struct + `new`/`alloc`/`stats`).
  - `mnemosyne-heap/src/numa.rs` (357 L) →
    `numa/{mod, linux, windows, fallback}.rs` — separate the NUMA execution
    primitives by platform target (`mbind` on Linux, `VirtualAllocExNuma` on
    Windows, no-op/plain fallback elsewhere); `mod.rs` keeps the shared
    `NumaError`, cross-platform `first_touch`, and cfg-gated re-exports.
    Verified on both the Windows host and an `x86_64-unknown-linux-gnu` check.

- Nine deep vertical module splits across `mnemosyne-core` and
  `mnemosyne-local`, each enforcing SRP on previously mixed-concern files:
  - `policy.rs` (347 L) → `policy/{mod, alloc_policy, impls, marker}.rs`
  - `size_class.rs` (555 L) → `size_class/{mod, info}.rs`
  - `sync.rs` (458 L) → `sync/{mod, wide, narrow}.rs` (platform-cfg explicit)
  - `per_cpu.rs` (325 L) → `per_cpu/{mod, types, ops}.rs`
  - `bin_stats.rs` (532 L) → `bin_stats/{mod, batch, snapshot}.rs`
  - `tls_slot.rs` (461 L) → `selector_traits.rs` + `tls_slot.rs` (DIP traits extracted)
  - `aligned_vec/length.rs` (588 L) → `length.rs` + `element_ops.rs`
  - `mnemosyne-decay/src/lib.rs` → `engine.rs` + `events.rs` + `orphan.rs` + `lib.rs`
  - `local_alloc/freelist_keys.rs` extracted from `local_alloc.rs`

  No public API change on any split; all 412 tests pass.

- `mnemosyne-decay` decomposed into a deep vertical module hierarchy (SRP):
  `engine.rs` — adaptive thread loop; `events.rs` — Condvar-based step/wake
  signals; `orphan.rs` — per-backend orphan-pool draining. `lib.rs` is now a
  164-line public-API façade. No public API change.

- `allocate_segment` retries after a purge on the first OS allocation failure.
  When `B::allocate(SEGMENT_MAPPING_SIZE)` returns null, the allocator now
  calls `purge_segment_pool::<B>()` to release all retained free segments back
  to the OS (they are exclusively pool-owned at that point and cannot be
  referenced by any thread-local allocator) and retries the OS mapping once.
  This is the OOM recovery path previously held in the stale
  `refactor/mnemosyne-free-helpers-split` branch, re-derived against main.

- `AlignedVec` query, search, sort, and in-place reordering methods extracted
  into a new `aligned_vec/query.rs` module (SRP). `aligned_vec/length.rs`
  is now focused on operations that change the buffer's length or content;
  `query.rs` holds all delegating read-only, sort, reorder, and chunked-
  iteration methods. No public API change.

### Changed

- The workspace now requires Melinoe 0.10.0 and Themis 0.11.0, the current 
  provider releases. Mnemosyne does not consume the APIs those releases changed 
  (Melinoe's `ParallelExecutor` removal and `register_parallel_executor` 
  signature, Themis's generic NUMA-pinned storage and `unsafe` pinned-cell 
  traits).

- All `TEST_LOCK` acquisitions in the `global_alloc_tests` integration suite
  (28 sites) and in `mnemosyne-backend`'s recorder tests (5 sites) now call a
  shared `lock_test()` helper that uses `.unwrap_or_else(|e| e.into_inner())`
  instead of `.expect("poisoned")`. A panicking test no longer blankets
  subsequent serialized tests with `PoisonError` failures that hide their own
  subjects. (MN-TEST-LOCK-POISONING-HIDES-RESULTS)

- `ArenaMemoryStats` and `SegmentPoolStats` are now `#[non_exhaustive]`.
  Both are read-only telemetry snapshots returned by `arena_memory_stats`
  / `GlobalSegmentPool::stats`, never constructed by callers; no in-repo
  caller builds either via struct literal. Semver-relevant for
  `mnemosyne-arena`'s next version bump.

- `ScratchPool::with_scratch_bounded` and `ScratchBank::with_scratch_bounded`
  record each depth's high-water request (the slot's *provision*), and
  `ScratchPool::release` / `ScratchPool::reset` (plus `ScratchBank`
  pass-throughs) reclaim what the working set no longer needs. The pool
  previously had no shrink path at all: a slot grew to the largest transform
  the thread had ever run and held it until thread exit — for executor
  workers, the life of the process. The apollo retention probe measured ~7.2 MB
  so retained across 24 workers (`ATLAS-APOLLO-WORKER-RETENTION`). `release`
  is for quiescent points, not per-call: warm reuse stays zero-allocation,
  which is the property the pool exists to produce and the acceptance oracle
  for the retention item.

- `AlignedVec::shrink_to` reallocates the buffer down and returns the surplus
  to the allocator — the deallocation counterpart `grow_to` always lacked.
  It never grows, clamps `len`, and reclaims the allocation entirely at
  capacity zero.

- `BackendMemoryStats::hugepage_hint_calls` counts the huge-page hints issued
  to the OS for freshly mapped regions. `hint_hugepage` discards `madvise`'s
  result by design, so the decision to advise previously had no observable at
  all and the three tests named after it could not fail; the counter is that
  observable. Zero on every target that issues no hint (everything but Linux,
  and Linux under Miri), the same way `page_reset_calls` reads zero where
  `page_reset` is unsupported.

- Enable the shared hosted mdBook test for the two included Mnemosyne
  allocator examples by staging the real `mnemosyne-memory` library target.
  Exact PR and merged-default CI, Miri, MSRV, mdBook, and Pages gates pass;
  live Pages returns HTTP 200.

### Changed

- **Scratch retention is bounded** (`ATLAS-APOLLO-WORKER-RETENTION`).
  `AlignedVec` retains its existing doubling growth policy, preserving
  amortized reallocation and copy traffic. The new quiescent `release` path
  trims idle slots to their recorded provisions, returning high-water storage
  without putting an allocation or shrink operation on the warm path.

- **Small-class ceiling raised to 16 KiB** (`MAX_SMALL_ALLOC_SIZE`, MN-461).
  Requests of 8-16 KiB previously left the size-class path for the large/huge
  path, which maps `size + SEGMENT_ALIGN + PAGE_SIZE` per allocation, so each
  such object reserved its own ~2 MiB segment and cost 41 ns per alloc+free
  against 2.6 ns on the class path. Four classes (10240, 12288, 14336, 16384)
  now serve the window at 2.7 ns, and a workload holding 256 such objects maps
  12 MiB instead of 535 MiB. `NUM_SIZE_CLASSES` is 48. The size-to-class table
  is indexed by 16-byte granule rather than by byte, which keeps it at 1 KiB;
  every class size is a multiple of `MIN_BLOCK_SIZE`, so the mapping is
  unchanged for every request.

- The allocator benchmark host preparation now consumes Themis's
  presence-proven efficiency view and Windows processor-group masks. This
  removes the remaining local flattened-processor shift arithmetic while
  preserving typed absence, homogeneous-host handling, launcher-mask
  intersection, and the Criterion timed region.

- The allocator benchmark harness asks `themis::CpuTopology` which processors
  are performance cores instead of parsing the Windows
  `GetLogicalProcessorInformationEx(RelationProcessorCore)` records itself.
  themis owns that query for the whole stack, and its typed absence is carried
  through rather than replaced by a guess: a host that reports no efficiency
  classes is now distinguishable in the run's first line from a host that
  reports one. Placement is unchanged on the development host, which still
  binds to mask `0xc03c03`; the power-throttling opt-out and the Criterion
  sample budgets are untouched.

- The allocator benchmark suite now prepares its own process before taking a
  sample: it opts out of Windows power throttling and binds to the host's
  performance cores, selected by `EfficiencyClass` rather than by assuming the
  low logical indices. Rows measuring the allocator under test run at fifty
  samples over two seconds with a one-second warm-up; comparator columns keep
  the previous smoke budget, because they feed a report rather than the
  regression gate. Each run reports what it achieved on its first line, so a
  run that could not be prepared is visibly not comparable with one that was.
  Across three identical runs the gate-row median spread falls from 12.3% to
  1.9% and rows exceeding their own regression ceiling from five of twelve to
  one; suite runtime is 232-244 s against its 300 s bound, and the
  single-iteration CI smoke is unaffected. No benchmark body, workload, or
  threshold value changed. `benchmark_summary` gains `--repeat-spread`, which
  checks that repeated runs agree within the ceilings the gate itself uses, and
  `scripts/allocator_measurement.py` runs the whole procedure. The
  source-controlled baseline is deliberately not refreshed: one gated row still
  disagrees with itself (MN-466). See
  `benchmarks/allocator_baseline_metadata.md`.

- **Breaking.** `Segment::is_owned_by` is removed from `mnemosyne-memory-core`.
  Its `&self` receiver retagged the whole 2 MiB segment header to read one
  field, which races any concurrent remote-thread write to that segment — the
  same class as the receiver methods removed above, and the reason MN-439
  replaced every other such accessor. Callers use the raw-pointer form:
  `Segment::owner(segment)` followed by `SegmentOwner::matches(slot_ptr)`, or
  `matches_thread_id(current_thread_id())` on Windows x86-64. It is removed
  rather than wrapped, because a forwarding wrapper would keep the retag
  reachable. Confirmed by `cargo semver-checks` as a major-class removal; no
  caller existed in this repository or anywhere in the Atlas stack.

- **Breaking.** Allocator mapping provenance now remains attached from backend
  allocation through aligned segments, page lists, free-list links, per-CPU
  caches, and tagged atomic heads. Low-level page callers must use the
  segment-addressed forms: `Page::parent_segment_of(page_pointer)`,
  `Page::page_start_in_segment(segment, page_index)`,
  `Page::initialize_free_list_in_segment(segment, page_index, ...)`, and
  `Page::pop_block::<P>(page_pointer)`. The former receiver methods could not
  prove access to the parent mapping and made page-scoped exclusivity claims
  incompatible with remote frees, so they are removed rather than wrapped.
  Strict Miri passes the 18-test core suite, the page-list parent-segment
  occupancy update under both borrow models, and the exact Leto single-write
  storage constructor/drop path. See ADR 0009.

- **Breaking.** `Segment::next_free_segment` is an `AtomicPtr<Segment>` rather
  than a `*mut Segment`. The pool stack's `pop` clears this link after its CAS,
  on the reasoning that the CAS made the popper the exclusive owner — but that
  only excludes threads reading the head *after* the CAS, so a popper that read
  the same head before it could read the field while the winner wrote it. As a
  plain pointer that is a data race and undefined behaviour; loom reported it as
  a causality violation. Every access is `Relaxed`: the link carries no
  happens-before obligation of its own, since publication and observation are
  the head CAS's `Release`/`Acquire`. See ADR-adjacent notes at the field and
  MN-455.

- **Breaking.** `mnemosyne_local::ensure_options_initialized` is no longer
  exported from the crate root; it is reachable through
  `mnemosyne_local::internal`, which was already one of its two paths. It is
  not a consumer entry point — its callers are the
  `impl_local_allocator_selector!` expansion and `mnemosyne-heap`, which
  already imported it from `internal`. Code invoking the macro needs no edit,
  because `$crate` resolves inside the defining crate; only a direct caller of
  the root path changes an import.

- Move the complexity audit and external gap analysis into `docs/` and update
  all current links and PM references; the repository root now contains only
  sanctioned manifest artifacts.

### Fixed

- `allocate_segment` no longer hands out orphaned segments. An orphan still
  holds blocks a finished thread allocated, so a caller that returned it
  through `deallocate_segment` put live memory in the free pool, where
  `purge` unmapped it or a later allocation re-initialized it; the
  ThreadSanitizer job faulted writing a libtest channel block this way.
  Thread caches now adopt orphans through the new `acquire_segment`, whose
  `AcquiredSegment::{Free, Orphan}` result replaces the
  `pages[1].block_size` heuristic that told the two apart.
- Replace the NUMA binding test's existence-only result check with an exact
  `Ok(())` assertion. Hosted Rust verification, Loom, and Miri pass at
  provider head `39d76d2` (run `32024295467`).

- **Breaking.** Key the allocator statistics surface by policy:
  `mnemosyne_local::thread_allocator_stats` and
  `mnemosyne::memory_stats_generic` now take the allocation policy as their
  first generic parameter. Both previously routed through the policy-blind TLS
  selector and always reported the standard allocator, so an application
  running `MnemosyneAllocator<HardenedPolicy>` received a near-empty snapshot
  of a cache it had never allocated through — a wrong answer rather than a
  missing one, since each `(backend, encryption mode)` pair owns its own
  allocator (ADR 0001). Callers name the policy they allocate with;
  `mnemosyne::memory_stats()` is unchanged and supplies `StandardPolicy`, as
  the shorthand for `MnemosyneAllocator<StandardPolicy>`'s statistics. See
  ADR 0008.

- Replace sleep-synchronized decay tests with a generation/condition-variable
  completion seam, retaining background-worker coverage without polling.

- Bind the `themis` crate alias to the renamed `themis-topology` package so
  fresh Git dependency resolution follows the provider identity.

### Changed

- Retire the three command-line Clippy allows from the CI gate
  (ATLAS-MNEMOSYNE-CI-1). The workspace passes bare `-D warnings` under the
  pinned 1.97.0 toolchain with `--target x86_64-unknown-linux-gnu` (the
  runner's cfg(unix) code is otherwise stripped on Windows hosts): the
  `needless_return`/`collapsible_if` cfg(unix) madvise sites no longer fire,
  and the `missing_const_for_thread_local` false positive is already
  suppressed at its site with its own removal trigger.

- Add a GitHub Release workflow that validates crate identity and package
  contents before publishing through crates.io Trusted Publishing.
- Keep cyclic workspace-only test dependencies path-only so Cargo excludes them
  from registry archives while the source workspace retains its full tests.
- Publish the occupied `mnemosyne` and `mnemosyne-core` package identities
  as `mnemosyne-memory` and `mnemosyne-memory-core` while retaining their
  Rust library crate names.
- Make `mnemosyne-build-util` publishable because it is a required build
  dependency, and mark the benchmark-only workspace package non-publishable.
- Segment alignment arithmetic and allocator benchmark support now live in
  named vertical leaves instead of generic `utils`/`helpers` modules. Benchmark
  registration, platform policy, failure handling, and allocation operations
  retain one canonical implementation; timed scenarios are unchanged.
- `mnemosyne-local` now keys its thread-local allocator caches by backend and
  free-list encryption mode. Owner-side frees, reallocations, cross-thread
  publication, and optional per-CPU publication encode links from the owning
  segment's mode, preventing mixed Standard/Hardened chains.
- `mnemosyne-arena` pool stacks now pack their tagged head and advisory count
  into one cache-line-aligned state object. The count remains atomic for
  lock-free advisory reads. Source-level layout and allocator tests pass; no
  throughput improvement is claimed until matched warm-pool benchmark rows
  are available.
- `mnemosyne-heap` now gives `Hbm` and `Gddr` independent zero-sized CUDA
  backend identities and retained segment/TLS pools. The shared CUDA driver
  remains the allocation provider because its managed-memory API does not
  select physical technology; no physical HBM/GDDR placement guarantee is
  claimed. `HostPinned` remains an independent staging pool.
- The additive tier backend surface advances `mnemosyne-backend` to 0.5.0,
  `mnemosyne-heap` to 0.3.0, and the top-level `mnemosyne` facade to 0.6.0.
- The workspace Themis, Eunomia, and Melinoe dependencies retain git sources
  with published-version requirements, so standalone Mnemosyne consumers
  resolve the provider graph without Atlas-local sibling paths. Archive
  preparation remains gated on publication of the provider crates.
- Production allocation invalid-state exits now use checked boundaries and the
  canonical corruption sink instead of `unreachable_unchecked`. Valid
  allocation paths are unchanged; no performance improvement is claimed.
- `mnemosyne-local` page-local allocation and intrusive-list code now lives in
  named vertical leaves for pointer access, block allocation/reclaim, list
  primitives, and allocator transitions. The page module remains a manifest;
  allocation behavior and timed paths are unchanged.

### Breaking

- The public `mnemosyne_arena::segment::utils` module is removed. Consumers
  should use the unchanged `checked_align_up` re-export from
  `mnemosyne_arena::segment` or `mnemosyne_arena`.
- Branded `Heap::realloc` and `TieredHeap::realloc` now return a typed
  `Result<Option<_>, ReallocError>` instead of losing the source block through
  `Option` on invalid layouts or allocation failure. `ReallocError` and
  `TieredReallocError` retain the original block for recovery, and invalid
  `new_size`/alignment pairs are rejected before raw allocator access. A zero
  `new_size` still frees the source and returns `Ok(None)`.
- `LocalAllocatorSelector` implementations must provide independent standard
  and encrypted-mode cache accessors. Implementors using
  `impl_local_allocator_selector!` receive the canonical implementation.
  `mnemosyne-local` advances from 0.2.0 to 0.3.0 for this public seam change.
- All published Mnemosyne crates now require Rust 1.95. Migration: update the
  consumer toolchain before resolving the default Eunomia provider source.
- `mnemosyne-local` now stores `PER_CPU_CACHE` behind a
  `OnceLock<Box<PerCpuCache>>` handle. Production backends do not reserve the
  720,896-byte cache table; explicit cache use allocates it on first access.
- `mnemosyne-prof` now owns deterministic hashing and stack interning in
  dedicated sampler leaves. The public `StackId` and `Sample` contracts remain
  unchanged; all sampler responsibilities now have dedicated canonical leaves.
- `mnemosyne-prof` now owns bounded frame capture and sampling-interval
  generation in a dedicated capture leaf. Sampling semantics and public
  contracts remain unchanged.
- `mnemosyne-prof` now owns active-sample sharded storage, accounting, lifecycle,
  and detached snapshots in a dedicated store leaf. The public `Sample` contract
  remains unchanged.
- `mnemosyne-prof` now owns profiler reset and allocation/free sampling
  orchestration in a dedicated sampling leaf. Crate-visible hook contracts and
  thread-local safety boundaries remain unchanged.
- `mnemosyne-prof` now owns report aggregation, symbol resolution, and leak
  report output in a dedicated report leaf. `dump_profile` and `dump_leaks`
  remain unchanged at the public boundary.
- `mnemosyne-prof` now tracks active-sample occupancy per cache-line-aligned
  shard instead of using a process-global counter. Free callbacks probe only
  their pointer's shard, and missing shard maps are no longer allocated during
  removal.
- Completed the PR #9 segment lifetime-lock audit against its pre-lock parent.
  The lock remains the reclamation ownership seam; the noisy provider-state
  benchmark comparison did not justify a synchronization mutation.
- Added a source-matched `mnemosyne-benchmarks` segment-lock Criterion leaf with
  a zero-sized unlocked control and bounded persistent workers. The measured
  lock baseline is recorded without changing allocator synchronization policy.
- Closed the maximum-small deallocation audit: the `large/8192` row remains an
  in-place same-owner free, and the matched default-feature comparison records
  Mnemosyne `36.960 ns` versus RpMalloc `6.1139 ns`. Added a value-semantic
  probe regression for the branch classification; no speculative allocator
  mutation was justified.

## 0.4.0 - 2026-07-13

### Breaking

- `mnemosyne-backend` 0.3.0 and the `mnemosyne` 0.4.0 facade remove
  `WgpuStagingBackend`, `WgpuCallbacks`, callback registration, and their
  selector implementations. WGPU 30 mapped-write views do not satisfy the
  generally writable raw-pointer contract required by `MemoryBackend`.

### Migration

- WGPU consumers own buffer creation, mapping, explicit byte-slice transfers,
  and resource lifetimes in their provider crate. Do not substitute a host
  allocator or label ordinary host storage as WGPU-pinned memory.

### Changed

- Consolidate the three Themis declarations into one workspace-owned exact
  provider revision, preventing duplicate source identities in integrators.
- Pin Eunomia and Melinoe in the workspace dependency SSOT so standalone Git
  consumers resolve one reproducible provider graph.
- `mnemosyne-local` now requires Melinoe 0.9.0, preserving one provider version
  after Melinoe encoded parallel-executor validation as a capability newtype.
  Mnemosyne does not consume the changed registration API.

### Fixed

- Segment and huge-allocation pool heads now serialize pointer observation
  through successor access or detachment. The decay sweep can release a
  detached mapping only after every concurrent observer exits; tagged CAS
  state alone prevented stale updates but did not provide memory reclamation.

- `mnemosyne-arena::AlignedVec::into_vec` now releases its distinct aligned
  source allocation after copying initialized elements into the standard
  `Vec`; conversion no longer leaks the source buffer.
- Cached small-page metadata pointers retain their segment mapping provenance
  through raw projections, and cross-thread frees no longer create exclusive
  references to owner-managed page metadata. The exact Hermes allocation/free
  regression passes Miri under Stacked Borrows and Tree Borrows.
- Latent `nightly_tls` build break: `mnemosyne-prof` imported
  `get_profiler_state` unconditionally although its definition is
  `#[cfg(not(nightly_tls_active))]` — an E0432 whenever the nightly
  `#[thread_local]` path activated (masked on Windows/MSYS2 hosts where the
  stable `rustc` PATH-shadows rustup's nightly, leaving the gate vacuous). The
  import now carries the matching cfg; verified by forcing `RUSTC` at the real
  nightly binary (prof and local both compile under `--features nightly_tls`).
- Interim safeguard for the mixed-encryption-policy chain-corruption hazard
  (ADR 0001 step 1): `Segment::cookie_for::<P>` — the single encode/decode
  chokepoint — debug-asserts the policy's `ENABLE_FREE_LIST_ENCRYPTION` matches
  the segment's recorded mode, so interleaving an encrypted and unencrypted
  policy on one backend aborts loudly in debug/CI instead of silently
  corrupting a free list. Release builds compile the check out.

### Changed

- Stack-interner reclamation removes the final entry and content key under the
  owning shard lock, then releases both `Arc` allocations after unlocking so
  deallocation cannot extend or re-enter the critical section.
- `mnemosyne-local` now requires sibling Atlas `melinoe` `0.8.0`, and the
  lockfile resolves Themis to `0.9.17` so local Atlas consumers share the same
  Melinoe provider generation. This closes the Cargo metadata conflict observed
  when Kwavers resolved `mnemosyne-local` together with current Themis/Melinoe.
- `mnemosyne-prof` stack interning now routes captured stacks across 64
  cache-line-aligned shards by stack hash, with the shard encoded into
  `StackId`. First-seen `Arc<[usize]>` construction happens outside the shard
  lock and races recheck before insertion; id recycling remains local to the
  shard. This removes the single global `StackInterner` mutex from the
  leak-detector allocation/free path. Evidence tier: value-semantic tests plus
  empirical Criterion measurement.
- Optional Eunomia scratch support now resolves Eunomia from the sibling Atlas
  checkout, so local Atlas consumers can enable `mnemosyne/eunomia` without a
  network fetch and still use Mnemosyne's sealed scratch element impls for
  `eunomia::Complex`.
- Migrated the workspace to **edition 2024 / resolver 3** with a pinned MSRV of
  Rust **1.87** (clippy's `incompatible_msrv` proved 1.85 dishonest — const
  `usize::is_multiple_of`). Edition-forced: `unsafe extern` blocks,
  `#[unsafe(no_mangle)]` on the C-shim exports, granular
  `unsafe_op_in_unsafe_fn` blocks on the hot paths, and a style-2024 reformat.
  Consumers now require a Rust 1.87+ toolchain.
- The nightly-rustc detection probe (previously copy-pasted across three
  build scripts) is now the single `mnemosyne-build-util::emit_nightly_tls_cfg`;
  `mnemosyne-prof`, `mnemosyne-benchmarks`, and `mnemosyne-local` build scripts
  are thin callers.

### Removed

- Removed the internal `num-complex` scratch compatibility feature from
  `mnemosyne` and `mnemosyne-arena`. The retained complex scratch contract is
  `eunomia::Complex` behind the `eunomia` feature; a local Atlas consumer scan
  found no remaining `mnemosyne/num-complex` user.

### Testing

- Added `mnemosyne-backend` value-semantic WGPU callback round-trip coverage
  and migrated the existing global-allocator WGPU policy test to the typed
  registration API. Verified the sibling `hephaestus-wgpu` consumer with
  check, clippy, and nextest (129/129).
- Added focused `mnemosyne-prof` tests for stack-interner shard coverage,
  shard/local-id encoding, same-shard id recycling, and concurrent
  distinct-shard interning. Added a real Mnemosyne leak-detector-on alloc/free
  Criterion group (`Leak detector allocator cycle latency/Mnemosyne`) and
  summary filtering; current measured medians are small/32 `1.1940 us`,
  medium/1024 `1.1215 us`, and large/8192 `1.1543 us` (10 samples, 500 ms
  measurement).
- Added `mnemosyne-arena --features eunomia` scratch-pool coverage that verifies
  exact length, alignment, zero initialization, and value-preserving reuse for
  `eunomia::Complex` lanes.
- Added `mnemosyne --features eunomia` integration coverage for the public
  `mnemosyne::scratch` re-export over `eunomia::Complex`.
- `fuzz/c_shim_api` gains an op-sequence mode (input LSB selects mode): a
  bounded 8-slot table with seeded per-slot write/verify oracles exercises
  adjacent-block metadata clobber and realloc chains that single-op coverage
  cannot reach; all live slots freed on `Drop`. 9 value-semantic smoke tests
  through the no-libFuzzer library path.

- `mnemosyne-local` now builds cleanly on the Atlas consumer test surface after
  the allocator reclaim-counter consolidation: the hot allocation reclaim path
  passes the thread-local `cross_thread_reclaimed` sink, free/reclaim call sites
  use the canonical branded list mover, test fixtures implement the current
  `BackendPools`-based `HasSegmentPool` contract, and `realloc` imports the
  core `locate_segment` SSOT used by the small-realloc path.
- Orphan-segment adoption no longer re-keys encrypted free lists: an adopted
  orphan's live chains are encoded with the keys already in its header (read
  concurrently by remote freeing threads), so `push_owned_segment` keys only
  never-encoded segments, and adoption gates on policy compatibility —
  a mismatched orphan returns to the pool for a matching-policy thread
  (`acquire_policy_compatible_segment`). Previously a hardened-policy thread
  adopting any encrypted orphan corrupted its free lists (abort on the bounds
  check) and raced concurrent key readers. Regression tests prove the encoded
  chain decodes end-to-end and the mismatch skip (verified failing under the
  old behavior).
- `TaggedSegmentStack::pop` retried with a `Relaxed` CAS-failure ordering while
  dereferencing the returned head's `next_free_segment` — an unsynchronized
  read against `push`'s Release publication (data race on weakly-ordered
  targets). The failure ordering is now `Acquire`.
- `mnemosyne-prof`: interned stack-slice hashes depended only on the last frame
  (`write_usize` replaced state instead of mixing), collapsing the intern map
  to one collision chain under the global mutex; frees while profiling was
  disabled never evicted resident samples (false leak reports plus a permanent
  cold-path tax on every free); concurrent hook/flag registrars could strand
  the aggregate active flag stale; and `on_alloc` passed the leak-detector
  flag inverted, letting a stale sampling budget hide allocations from leak
  tracking. All four fixed with value-semantic regression tests.
- `mnemosyne-decay`: a `configure()` racing the dying purger between its
  zero-cadence read and `SPAWNED` release could leave a non-zero cadence with
  no purger thread. The shutdown handshake now releases, re-checks, and
  re-claims via RMWs meeting in `SPAWNED`'s modification order.
- CUDA backend: `cuInit` probe state moved from cross-thread `static mut` to
  atomics; the registry unregister scan no longer early-exits on a stale count
  snapshot (a concurrent register could hide the target slot, permanently
  leaking the device allocation); init-race losers yield after a bounded spin;
  docs state the real null-on-unavailable contract (no host fallback exists).
- `mnemosyne_dump_leaks` saturates its count at `i32::MAX` instead of a
  wrapping cast that could collide with the `-1` error sentinel.

### Added

- `fuzz/c_shim_api`, a cargo-fuzz target for the `mnemosyne-c-shim` ABI over
  arbitrary `(op, size, nmemb, alignment)` inputs. The resource-bounded executor
  drives the real exported `malloc`/`calloc`/`realloc`/`aligned_alloc`/
  `posix_memalign`/`malloc_usable_size` functions and asserts null-or-valid
  allocation contracts, alignment, usable-size lower bounds, zeroed calloc
  prefixes, and initialized realloc preservation.
- Default `parallel` and `mnemosyne-memory` feature contracts across every
  Mnemosyne package. Leaf crates expose zero-dependency marker features; the
  top-level `mnemosyne/mnemosyne-memory` feature preserves the branded
  heap-backed default memory surface.
- `mnemosyne-core::kernel_budget` (atlas ADR 0002): `KernelResourceBudget`
  (registers/thread, shared-mem/block, threads/block; zero-thread launches
  rejected at construction) and `OccupancyLimits` with fully-`const`
  per-resource limiters and a `blocks_per_unit` binding-constraint minimum.
  This is the budget *vocabulary* GPU occupancy planning consumes — GPU
  compilers assign registers, so nothing here allocates; capacities arrive
  as plain quantities (themis `GpuTopology` accessor values, keeping
  mnemosyne-core `no_std`/dependency-free), and unreported capacities
  surface as `u32::MAX` "no information" rather than a fabricated bound.

### Breaking

- WGPU registration now accepts `&'static WgpuCallbacks` and returns
  `Result<(), WgpuCallbackRegistrationError>`. Runtime callback replacement is
  removed because it could pair a live allocation with another generation's
  deallocator.
- Sourced all brand machinery from the [`melinoe`](https://github.com/ryancinsight/melinoe) crate, making it the single source of truth for the ecosystem's brand identity and capability tokens. `mnemosyne-heap` no longer defines its own `Invariant<'brand>` marker or `AllocatorToken<'brand>`; the heap's `scope`, `BrandedBlock`, `BrandedCell`, `BrandedBox`, and `BrandedVec` now use melinoe's `InvariantLifetime<'brand>` marker and `ThreadLocalToken<'brand>` (minted by melinoe's `thread_local_scope`). Public renames: `AllocatorToken` → `ThreadLocalToken`, `Invariant` → `InvariantLifetime` (re-exported from `mnemosyne` and `mnemosyne-heap`). Both `ThreadLocalToken` (`PhantomData<*const ()>`) and the former `AllocatorToken` (`PhantomData<*mut ()>`) are `!Send + !Sync`, so all thread-confinement and brand-uniqueness proofs are preserved — verified by the unchanged `compile_fail` doctests (token `!Send`, `BrandedBox`/`BrandedVec` `!Send`, brand cannot escape its scope, cross-scope tokens/heaps cannot mix) plus the full heap unit/integration suite.
- The `melinoe` dependency tracks `main` with no pinned rev (`branch = "main"`, `default-features = false`), so the heap always builds against the latest published brand semantics.
- `BrandedBlock::cast<U>` is now an `unsafe fn`: it was callable from safe code
  to transmute-and-drop (`alloc_init(0usize)` → `.cast::<String>()` → `free`
  runs `String::drop` over integer bytes). `BrandedCell<'brand, T>` is now
  invariant in `T` (it is `Copy` with token-mediated interior mutability, so
  covariance allowed a safe dangling-reference exploit; a `compile_fail`
  doctest pins the rejection).
- Removed the dead `mnemosyne_core::sync::SpinLock` (no user remained after the
  huge-pool Treiber-stack conversion; its safe `unlock()` was callable without
  holding the lock).
- Removed the no-op `parallel`/`mnemosyne-memory` marker features from every
  leaf crate (they gated zero `cfg` sites); the top-level
  `mnemosyne/mnemosyne-memory → branded` forwarding remains. The permanent
  process-wide CUDA vectored-exception handler that converted in-page errors
  and nvcuda access violations into a silent `ExitProcess(0)` is replaced by a
  probe-window-gated handler that records the failure and terminates only the
  probing worker thread; `stagger_nextest_init` (test-runner detection on the
  production init path) is deleted.

### Migration

- Define one static pair with `unsafe { WgpuCallbacks::new(allocate,
  deallocate) }`, documenting its lifetime, pairing, and no-unwind contract,
  then call `register_wgpu_callbacks(&CALLBACKS)?`. Reuse that exact static for
  idempotent initialization; do not construct parallel callback identities.
- Replace references to `mnemosyne::AllocatorToken` / `mnemosyne_heap::AllocatorToken` with `ThreadLocalToken`, and `Invariant` with `InvariantLifetime`. Code that obtains its token from the `branded_scope`/`scope` closure parameter needs no change (the token type is inferred).
- Wrap `BrandedBlock::cast` call sites in `unsafe` and discharge the documented
  layout + initialization/drop contract (freshly-allocated uninitialized
  storage written before use satisfies it, as `Heap::alloc_init` does).

### Changed

- Consolidation cycle 2 (redundancy-free SSOT pass): one
  `mnemosyne_core::abort::abort_on_corruption` for all corruption aborts;
  `Block::get_next/set_next` forward to their `_dynamic` twins;
  `Page::parent_segment`/`Segment::cookie_for`/`locate_segment` centralize the
  ~12 segment/cookie recovery copies; one `current_thread_id()` for the
  `gs:[0x48]` TEB read (was in three crates); `commit_in_place_free` +
  `do_local_free_internal` delegation collapse the duplicated free-transition
  arms; one `move_page_between_lists_branded`; `small_realloc_fits_existing_class`
  routes through `size_class::round_up_size`; `SecurePolicy`/`HardenedPolicy`
  fold into `mnemosyne-core::policy` (SSOT with `StandardPolicy`, with
  `mnemosyne-hardened` a thin re-export); `HasSegmentPool` reduces to one
  required `pools() -> &BackendPools` with default accessors, collapsing six
  copy-pasted per-backend blocks; `core/types/page.rs` splits into
  `page/{occupancy,init,reclaim}` leaf modules; benchmark bodies deduplicate to
  one generic `bench_*_case<A>` with a single `GATE_ROWS` threshold table.
- Cross-thread reclaim count accumulates in a per-`ThreadAllocator` field
  folded into the global atomic on `Drop`, removing a process-global
  `fetch_add` from the allocation-side reclaim path (cache-line ping-pong under
  producer/consumer loads).
- Huge-allocation cache behavior: the upward bucket scan stops once a bucket's
  lower bound exceeds `HUGE_POP_FIT_CAP (4) ×` the request, bounding cache-hit
  over-provision to <8× (a 20 KiB-class request can no longer pin a 16 MiB
  cached mapping whose RSS stays committed); the bucket count is derived from
  `MAX_CACHED_HUGE_SIZE` (11, was 16 — buckets 11–15 were unreachable dead
  statics scanned on every miss); exact-bucket fit misses restore the rejected
  chain with one splice CAS in original order instead of one CAS per segment.
- `ArenaMemoryStats` reports the enforced runtime retained-segment cap (not the
  compile-time limit) and gains `retained_huge_blocks`/`retained_huge_bytes`;
  `mnemosyne::MemoryStats` and the benchmark memory report forward them.
- The CUDA backend is a directory module (`backends/cuda/{loader, veh,
  registry, context, mod}.rs`): one cached library loader (temp-context calls
  no longer re-dlopen), one symbol resolver, and one monomorphized driver over
  a ZST `CudaAllocOps` strategy replacing three cloned `MemoryBackend` impls.
- Workspace profiles are pinned (dev/test `line-tables-only` + overflow
  checks, release stripped, a dedicated `profiling` profile) and
  `.config/nextest.toml` commits the 30 s slow / 60 s terminate test budget.
- `decay_step` no longer sweeps `DefaultBackend` (its pools are populated only
  by test fixtures; the swept-backend list now documents its closed-set
  maintenance hazard).
- Restored the no-argument tagged-stack head constructor used by
  `TaggedSegmentStack` and routed huge-pool rejected-chain restoration through
  `TaggedSegmentStack::push_chain`, making the batch CAS path production-live
  instead of test-only. Evidence tier: compile-time validation plus downstream
  Kwavers FWI integration; arena fmt/check/clippy pass, and downstream Kwavers
  FWI nextest passes.
- Consolidated `BrandedVec` shrink mechanics into a private `shrink_to_len`
  helper shared by `shrink_to_fit` and `into_boxed_slice`. The boxed-slice
  conversion still owns slice construction and ownership transfer; only the
  free-empty/realloc-to-length allocation transition is shared.
- Centralized arena NUMA bucket stealing in `segment/pool/numa_bucket.rs`.
  The huge pool and segment pool now share one `NUMA_BUCKETS` constant, one
  Themis-backed bucket conversion, and one generic nonlocal steal traversal.
  Evidence tier: value-semantic traversal tests plus `mnemosyne-arena` package
  gates; no benchmark speedup is claimed.
- Reduced `mnemosyne-prof` leak/dump memory pressure and contention. Live
  samples now store fixed-width `StackId` handles instead of owned
  `Box<[usize]>` stacks; a refcounted `StackInterner` stores one `Arc<[usize]>`
  per distinct live call stack, releases it on the last free, and recycles id
  slots. Stack capture uses a fixed stack buffer, repeat call sites avoid boxed
  frame allocation, and dump paths release shard mutexes before symbolication
  and file I/O. Evidence tier: value-semantic interner and snapshot unit tests
  plus package clippy, nextest, doctest, rustdoc, and stable/nightly-TLS compile
  checks.
- Fixed the hidden `mnemosyne-prof/nightly_tls` allocation fast path by routing
  `on_alloc` through `tls::should_skip_alloc_fast_path` instead of reaching into
  `tls.rs`'s private `THREAD_STATE`. The TLS module now owns the reentrancy and
  sample-budget check for both the nightly `#[thread_local]` backend and the
  stable TLS backend, and shared `sample_debit` arithmetic saturates oversized
  allocation sizes before signed budget subtraction. Evidence tier: `rustup run
  nightly cargo check -p mnemosyne-prof --features nightly_tls`, package clippy,
  nextest, and rustdoc.
- Split `mnemosyne-backend` by concern into five sibling leaf modules: [`mapping`](crates/mnemosyne-backend/src/mapping.rs) owns the `MemoryBackendWrapper` shape and central `impl MemoryBackend` block, [`guard`](crates/mnemosyne-backend/src/guard.rs) owns guard-region installation, [`reset`](crates/mnemosyne-backend/src/reset.rs) owns page-reset/decommit helpers, [`recorders`](crates/mnemosyne-backend/src/recorders.rs) owns telemetry counters and snapshots, and [`backends`](crates/mnemosyne-backend/src/backends/mod.rs) owns the per-OS / per-platform implementations. Public re-exports keep the canonical `mnemosyne_backend::*` import paths unchanged. Evidence tier: source-level static dispatch plus the backend unit suite and allocator benchmark threshold gate.
- Added the opt-in `mnemosyne-local/dealloc-probe` feature for deallocation branch-mix auditing. Default builds compile out the probe; feature builds expose `dealloc_counters::{reset, record, snapshot, total}` and record one Relaxed atomic increment at each committed `thread_free` arm. The integration test drives real `thread_alloc` / `thread_free_layout` calls and asserts layout-proven same-owner small frees all record as `InPlaceSmall` with zero huge-classifier or cold-path hits. Evidence tier: value-semantic integration test plus feature-gated unit tests.
- Extended the benchmark-summary enforcement set to include five realloc latency rows (`within_class_24_to_32`, `cross_class_32_to_64`, `within_class_6k_to_8k`, `cross_class_8k_to_16k`, `huge_shrink_4m_to_2m`) so future allocator changes cannot regress those paths outside the selected gate. Evidence tier: benchmark-summary config tests plus threshold-gate execution.
- Continued unsafe-discipline closure in `mnemosyne-core` and `mnemosyne-local` by documenting the `Segment` `Send`/`Sync`, Windows TEB thread-id read, local-free unchecked pointer/cookie updates, and native/ASM TLS allocator-pointer dereference invariants. No behavior change; evidence tier: clippy, nextest, doctests, and rustdoc.
- `purge_segment_pool`/`reset_segment_pool` now detach each NUMA node's retained
  chain under a single lock (new `NodeSegmentPool::take_all`) and run the OS
  release/reset off-lock, instead of one lock acquire/release per segment. With
  up to `MAX_RETAINED_SEGMENTS_LIMIT` (1024) segments this replaces up to ~1024
  lock round-trips on the per-node spinlock with one per node, so the decay
  thread no longer serializes round-by-round with allocators on the segment-refill
  hot path (mirrors `GlobalHugePool::purge`). Telemetry (`purge_calls`/`purged`/
  `reset_*`) is unchanged. Covered by a `take_all` value-semantic test.
- `GlobalSegmentPool::new`/`GlobalHugePool::new` build their node arrays from the
  `NUMA_BUCKETS` SSOT (`[const { Node*Pool::new() }; NUMA_BUCKETS]`) instead of a
  hand-written 16-element literal, so the fan-out can never drift from the constant.
- Huge-pool retention is now bounded by bytes per bucket, not just block count.
  A flat `MAX_CACHED_HUGE_BLOCKS` (1024) count cap let a large-size bucket retain
  up to ~16 GiB of idle mappings (1024 × 16 MiB); `bucket_block_cap` now caps each
  bucket at `min(MAX_CACHED_HUGE_BLOCKS, MAX_CACHED_HUGE_BYTES_PER_BUCKET / max
  block size)`, bounding any one bucket to ~256 MiB while leaving the small-huge
  buckets at the full count cap (no warm-cache regression). Verified by a
  value-semantic test on the per-bucket budget invariant.
- `GlobalHugePool::pop` no longer pre-loads each node's `total_count` before
  calling `pop_from_node` (which already early-returns on an empty node), removing
  one redundant atomic load per huge pop on the hit path and per probed node on
  the steal path.
- Small allocations requiring alignment above `MIN_BLOCK_SIZE` (16) now use the
  small thread-cache path instead of always falling back to the large/huge path.
  `thread_alloc_checked` rounds the request up to a multiple of `align` and
  accepts a size class whose block stride carries the alignment
  (`class_to_size(c) % align == 0`); page starts are `PAGE_SIZE`-aligned and
  blocks are carved at `block_size` stride, so this guarantees every block is
  `align`-aligned. Non-power-of-two-stride classes (48/80/96/…) still fall
  through to the large/huge path, preserving correctness. Previously every
  `align > 16` request — e.g. 64-byte-aligned SIMD buffers — took the
  ~2 MiB-per-allocation huge path regardless of size; a downstream consumer
  measured 512 live 256-byte/64-aligned allocations dropping from ~1056 MiB to
  ~4 MiB mapped. The alloc, free, and realloc paths now share one routing
  decision (`small_path_class`, SSOT), so they can never disagree on whether a
  block is small (a disagreement would be UB): the free fast path
  (`LAYOUT_PROVES_SMALL`) and the in-place realloc target class are both derived
  from it, and realloc no longer picks a class whose stride cannot carry the
  alignment. Verified by value-semantic tests asserting returned-pointer
  alignment and usability across alignments {16,32,64,128,256} (including the
  non-power-of-two classes) and an aligned-realloc-grow alignment-preservation
  test.
- Large/huge allocation fallback paths in `mnemosyne-local` now share one
  helper that performs the real allocation and policy-selected byte
  initialization.
- Per-CPU cache allocation/free retries now perform at most one CPU-id refresh
  probe per attempt after CAS contention.
- Page-local small-allocation paths now share one helper for local free-list
  pop or lazy bump allocation plus allocation-count accounting.
- Orphan segment adoption now uses the guarded segment-aware page remote-free
  reclaim helper, avoiding atomic drains on empty page-local remote-free queues
  during adopted-segment scans.
- Allocation-side remote-free recovery now checks for an empty page-local
  queue inside `try_reclaim_and_allocate`, so active and full page recovery
  paths share one guarded drain helper.
- Allocator segment sweeps now share
  `Page::reclaim_thread_free_if_present_for_segment` for guarded remote-free
  reclamation, keeping the empty-queue fast path in one page-level API.
- Thread-exit owned-segment reclamation now checks page-local remote-free
  queues before attempting an atomic drain while still scanning every page's
  live allocation count.
- Periodic allocator defragmentation now checks page-local remote-free queues
  before attempting an atomic drain, matching targeted segment reclaim behavior
  while preserving occupied-page accounting.
- Allocator segment reclaim and defragmentation sweeps now call a
  segment-aware page cross-thread-free reclaim helper, reusing the known
  `Segment` pointer and page index instead of re-deriving them from the page
  address.
- `benchmark_summary` now parses summary CSV rows through a lending `Cow`
  iterator instead of collecting fields into a `Vec` and cloning the benchmark
  name.
- `benchmark_summary` now builds missing selected-row diagnostics directly
  from the baseline iterator instead of collecting missing benchmark names into
  a `Vec`.
- `benchmark_summary` now streams baseline comparison rows through a lending
  iterator instead of collecting `ComparisonRow` values and cloning benchmark
  names before CSV output and threshold checks.
- `benchmark_summary` now streams selected baseline excerpt rows directly to
  CSV writers instead of collecting them into an intermediate `Vec`.
- Split `mnemosyne-prof` TLS provider selection and per-thread hook state into
  `src/tls.rs`. Public profiler controls and allocation/free hook entry points
  remain in `src/lib.rs`; behavior and exported API are unchanged.
- Split the `mnemosyne` global allocator integration tests into basic
  allocation, stats/cache, realloc, policy/backend, and leak-detector leaf
  modules. Runtime behavior is unchanged; the integration root now owns only
  the global allocator declaration and shared imports.
- `mnemosyne-local` now uses `melinoe::thread_cached!` for the allocator TLS
  seed cache, preserving the nonzero randomized seed contract while removing
  duplicate local stable/nightly cache branches.
- Split `mnemosyne-heap` unit tests into heap, boxed, cell, vector, and trait
  leaf modules. Runtime behavior is unchanged; the root test module now owns
  only shared fixtures and module wiring.
- Removed `benchmark_summary`'s command-argument `Vec` allocation; known flags
  are parsed in one pass while preserving unknown-flag tolerance.
- Refreshed `benchmarks/allocator_comparison.md` from the current
  `system-jemalloc` Criterion benchmark matrix. The selected-row threshold gate
  passes after a focused segment-cache eviction rerun stabilized the only
  initial alert.
- Split the `benchmark_summary` binary into dedicated config, CSV, Criterion,
  report, allocator-rendering, metadata, and threshold modules. The entrypoint
  now only orchestrates the report pipeline, and the largest new leaf module is
  below the 500-line structural target.
- Added stable `std_tls` feature routing for allocator/profiler TLS selection
  and re-exported `MemoryBackendWrapper`/`LocalAllocatorSelector` through the
  top-level `mnemosyne` crate so consumers can name the monomorphized backend
  selector surface directly.
- Replaced platform-local current-CPU probes in `mnemosyne-local` with
  `themis::current_processor()`, making Themis the single source of topology
  identity for per-CPU allocator cache routing.
- Added `ScratchBank<T, const N>` to the scratch provider surface so transform crates can keep fixed role-specific scratch pools in one const-generic bank instead of duplicating per-role thread-local pool declarations. Verified by slot-independence scratch tests, `cargo check -p mnemosyne-arena`, clippy, and docs.
- Routed Rust `GlobalAlloc::dealloc` through a layout-aware small-free entry point that removes the large/huge classifier branch when the original `Layout` proves a small allocation; pointer-only `thread_free` remains the classifier-backed API for unknown-layout callers.
- Fixed the combined usable-size benchmark harness so the fresh allocation pointer is consumed through `black_box` before `usable_size` and before `dealloc`. The prior helper let LLVM cross-optimize the allocation/query/free sequence and produced an inverted Mnemosyne row (`large_8192` faster than small/medium). Focused Criterion now reports `small/32` and `medium/1024` near `2.3 ns`, with `large/8192` near `5.2 ns`.
- Added active RpMalloc benchmark coverage and reduced full-page local-free transition overhead by storing the proved owner allocator cache pointer on segments, avoiding redundant busy-bit writes for first frees from full pages, and moving full pages back to active pages with one branded list-token operation.
- Updated the `melinoe` lockfile resolution to `85d498bb` (`0.5.0`) and kept `mnemosyne-heap` as the single branded-token consumer.
- Made top-level branded heap re-exports an optional default `mnemosyne/branded` feature. Default users keep the same API; allocator-only builds can disable default features to avoid linking unused branded heap machinery.
- Replaced runtime size-class leading-zero arithmetic with a compile-time-generated `u8` lookup table for every small allocation size.
- Removed per-row allocator-name `Vec`, owned comparison-key, formatted-cell, lowercase, and Criterion path-normalization allocations from `benchmark_summary` by using borrowed slices, copy-sized display adapters, and direct writes into existing output buffers.
- Removed profiler dump snapshot clones and intermediate symbol vectors: `dump_profile` and `dump_leaks` now borrow active samples shard-by-shard, reuse exact retained stack slices, and stream report output directly.
- Converted the huge-allocation cache's `NodeHugeBucket` from a
  spinlock-protected intrusive list to a lock-free Treiber stack. The exact
  same-size bucket still finds a fitting segment behind undersized heads by
  restoring temporarily rejected segments, while higher buckets pop the head
  directly. `NodeSegmentPool` and `NodeHugeBucket` now share cache-line-aligned
  atomic wrappers from `segment/pool/cache_aligned.rs`; the huge-pool head uses
  a tagged pointer on 64-bit targets to prevent stale-head ABA under concurrent
  pop/push stress.

### Fixed

- Made `benchmark_summary` report and metadata writers create missing parent
  directories before opening output files, so a clean checkout without
  `target/criterion` reports selected-row absence instead of failing at file
  creation.

### Removed

- Removed tracked unreferenced scratch artifacts `scratch/test.cxx` and
  `scratch/test.exe`.

## 0.1.0

### Fixed

- Retained the active thread-local segment during local frees to avoid immediate segment recycling on hot allocate/free cycles.
- Fixed Unix backend constant typing so formatting can parse every target module.
- Bounded the global free segment cache and released excess empty segment mappings to the OS.
- Avoided segment-reclaim calls on hot local frees for the current thread-local segment.

### Fixed

- Fixed a debug-build underflow panic in `is_valid_alloc_request` / `is_valid_layout_alloc_request`: a branchless `(size - 1) < MAX_ALLOC_SIZE` formulation panics on `size == 0` under debug overflow checks (correct only in release). Every allocation validates size first, so a zero-size request panicked mid-allocation and corrupted the process-wide segment pool, cascading into unrelated test failures. Replaced with `size.wrapping_sub(1) < MAX_ALLOC_SIZE` (branchless, panic-free, semantically identical). Guarded by the zero-size assertions in both validator tests.
- Fixed a latent alignment UB in `mnemosyne-core::types::test_page_reclaim_thread_free` (surfaced by Miri): the test backed a page with a 1-byte-aligned `[u8; PAGE_SIZE]` array and wrote 8-byte-aligned `Block` pointers through it. Backed the storage with a `#[repr(align(64))]` wrapper. Production is unaffected (real page starts are `PAGE_SIZE`-aligned). The re-entrancy fix and doubly-linked owned-segment splice tests also pass under Miri with no UB.
- Closed a latent re-entrancy soundness hole on the guard-free small-allocation fast path: it borrowed the thread cache without checking the `is_allocating` busy bit, so a same-thread re-entrant allocation could create a second aliasing `&mut ThreadAllocator` (undefined behavior). The fast path now pops through the new `with_allocator_unguarded` primitive, which still consults the busy bit (returning `None` on re-entry) while skipping the guard set/clear writes. Pinned by `unguarded_fast_path_rejects_reentrant_borrow`.

### Changed

- Made `nightly_tls` compiler-channel-aware: stable builds, including `--all-features`, now compile the portable TLS path, while the unstable `#[thread_local]` path is enabled only when the active `RUSTC` is nightly.
- Consolidated heap APIs to one scoped `mnemosyne_heap::Heap<'brand, P, B>` backed by the single internal `RawHeap<P, B>` implementation. Removed the duplicate `MnemosyneHeap` and `BrandedHeap` public wrapper identities and updated tests/profiler coverage to use scoped branded ownership.
- Removed `MnemosyneHeap` and `BrandedHeap` from allocator comparison reporting. The benchmark matrix now compares the canonical Mnemosyne allocator against external allocator backends, and SnMalloc `huge_2m` rows are measured instead of reported as `N/A`.
- Added a value-semantic integration test suite (`mnemosyne-local/tests/hot_path_value_semantics.rs`) hammering the allocate/free/usable_size hot paths: distinct/non-overlapping/round-trip checks across every size class, allocate-free churn that drives page recycling and segment reclaim, and a zero-size-returns-null guard. The distinct/round-trip check catches corruption-class regressions (overlapping or wrong-class blocks from unchecked-indexing or size-mapping optimizations) that pass per-operation but fail end-to-end. Runs under `cargo test` (real backend), complementing the Miri-validated pure-logic unit tests.
- Completed the per-component complexity review in `docs/complexity_audit.md`: added C-ABI-shim and backend operation tables (all entry points O(1) plus the O(n) inherent work of `calloc` zeroing and cross-class `realloc` copy) and recorded the landed `Page::index_in_segment()` O(1) derivation foundation.
- Removed a dead `min` branch in the C shim's `realloc`: after the `new_size <= current_usable` early return, the copy length is provably `current_usable`, so the branch was unreachable. No behavioral change (pinned by `realloc_preserves_bytes_across_grow`).
- Enabled the jemalloc benchmark comparator on Windows via an opt-in `system-jemalloc` feature. `tikv-jemallocator` builds jemalloc from source, which does not link on windows-gnu (the jemalloc column was N/A); the feature instead links a system-installed static `libjemalloc_s.a` (e.g. MSYS2 `mingw-w64-*-jemalloc`) through a thin `GlobalAlloc` over jemalloc's sized `je_*x` API, with `build.rs` locating the lib from `PATH` (`*/{ucrt64,mingw64}/bin` siblings) or `MNEMOSYNE_JEMALLOC_LIB_DIR`. Default Windows builds are unchanged (feature off ⇒ jemalloc still skipped); non-Windows targets keep `tikv-jemallocator`. Run with `cargo bench -p mnemosyne-benchmarks --features system-jemalloc`. Verified: links and produces real numbers on windows-gnu (e.g. cycle latency small/medium/large ≈ 6.98 / 7.49 / 15.30 ns).
- Reduced Windows commit charge by ~`SEGMENT_ALIGN` (≈ 2 MiB) per segment: added `MemoryBackend::decommit` (Windows `VirtualFree(MEM_DECOMMIT)` / Unix `madvise(MADV_DONTNEED)`) and used it in `allocate_segment` to return the eagerly-committed alignment slack `[raw_ptr, aligned_addr)` to the OS while keeping the reservation releasable. Unlike `page_reset` (`MEM_RESET`), `decommit` actually drops commit charge. Records `decommit_calls`/`decommit_bytes` telemetry. Backends without it opt out via the default. Pinned by `decommit_telemetry_increments_call_and_byte_counters_only` and `wrapper_decommit_returns_slack_and_keeps_reservation_releasable`.
- Added `Page::index_in_segment()`, an O(1) address-derivation of a page's index within its segment, validated against the stored `page_index` field across a real segment (`page_index_field_matches_address_derivation`). This is the verified foundation for replacing the stored `page_index` with a doubly-linked `prev_page` back-pointer (O(1) page-list unlink) while keeping `Page` within its 64-byte cache line.
- Hardened the `AtomicFreeList` 64-bit pointer-packing deallocation queue: its `AtomicPtr` head retains block provenance while `map_addr` packs and unpacks the 48-bit address plus 16-bit counter; named `PACKED_PTR_BITS`/`PTR_MASK`/`COUNT_WRAP_MASK` constants document the portability contract. The one-word layout and O(1) count remain unchanged and strict Miri validates push/pop.
- Added a Miri-validated pure-logic test for the singly-linked page-list splice helper (`unlink_page_from_list`), which previously had no Miri-runnable coverage.
- Reduced `unlink_owned_segment` from O(owned-segments) to O(1) by converting the owned-segments list to an intrusive doubly-linked list (`Segment::prev_owned_segment`), routing both insertion sites through the single authoritative `ThreadAllocator::push_owned_segment`. Removes the owned-segment-count term from `try_reclaim_segment`. Pinned by `owned_segment_list_is_doubly_linked_and_unlinks_in_place`.
- Added `docs/complexity_audit.md`, a per-component asymptotic-complexity review confirming all per-allocation/per-free hot paths are O(1) and cataloguing the remaining cold-path super-constant operations with a reduction plan.
- Added an optional `nightly_tls` feature to `mnemosyne-local` that replaces the portable `std::thread_local!` cache accessor with an ELF/PE `#[thread_local]` static. The fast accessor lowers to a single segment-register-relative load with no `LocalKey::with` call or lazy-initialization guard — the mechanism mimalloc uses for its default heap — targeting the single-threaded small-allocation cycle-latency gap. The default build remains on stable Rust and is byte-identical; the feature requires a nightly compiler.
- Preserved thread-exit segment reclamation on the `#[thread_local]` fast path via a `std::thread_local!` `Drop` sentinel (`ThreadExitReclaim`), because `#[thread_local]` statics are not dropped on thread teardown. Reclamation logic is shared with the default `Drop` path through `ThreadAllocator::reclaim_owned_segments`, which now clears the owned-segment head to stay idempotent.
- Added a value-semantic nightly-only test proving the exit sentinel orphans a terminating thread's still-live owned segment.
- Expanded allocator benchmarks to compare Mnemosyne, mimalloc, and snmalloc across cycle latency, burst retention, and threaded small-allocation cycles.
- Added cross-thread free handoff benchmarks for Mnemosyne, mimalloc, and snmalloc.
- Added Mnemosyne memory telemetry for backend mappings and retained arena segments.
- Added current-thread live allocation, current-thread owned segment, and cross-thread reclaimed block telemetry.
- Added a release-mode `memory_report` CSV command for telemetry inspection.
- Replaced cross-thread free benchmark thread creation with persistent bounded-channel workers.
- Added per-size-class occupancy telemetry and report rows.
- Replaced threaded allocation benchmark thread creation with persistent bounded-channel workers.
- Added deterministic segment-cache eviction benchmark coverage and an `eviction_after` memory report row.
- Added arena purge telemetry for purged segment count, purge call count, and purged bytes.
- Added a `benchmark_summary` release command that extracts compact Criterion mean/median CSV rows.
- Added a `purge_after` memory report row proving retained segment cache purge behavior.
- Added a source-controlled selected Mnemosyne benchmark baseline excerpt.
- Added benchmark baseline metadata for platform, toolchain, and benchmark commands.
- Added current-to-baseline benchmark comparison CSV generation for selected Mnemosyne rows.
- Fixed `thread_free` segment metadata scope so small-allocation page-owner logic compiles after classification.
- Added value-semantic tests for benchmark summary CSV parsing and ratio computation.
- Fixed the memory retention-bound test assertion syntax.
- Stabilized the page-recycling test by asserting segment reuse and target size-class metadata.
- Changed `benchmark_summary` so source-controlled baseline refresh requires `--refresh-baseline`.
- Routed cross-thread small frees through page-local atomic free lists.
- Removed duplicate small-free segment metadata derivation.
- Preserved the hot local allocation path by batch-reclaiming page-local remote frees after local free blocks are exhausted.
- Centralized page-local cross-thread free reclamation in an inlined `Page::reclaim_thread_free` method.
- Added direct value-semantic tests for page-local remote-free reclamation.
- Bound global allocator routing to the zero-sized `StandardPolicy` allocation policy.
- Removed the panic-bearing `align_up` API and retained `checked_align_up` as the production alignment contract.
- Replaced hot-path `expect`/`unwrap` calls in `ThreadAllocator::alloc`, `alloc_cold`, `get_new_page`, and `try_recycle_page` with `debug_assert!` plus `core::hint::unreachable_unchecked` for verified structural invariants.
- Dropped the stale `align_up` re-export from `mnemosyne-arena::lib` to restore a clean workspace build.
- Changed benchmark threshold gating so quick-mode summary extraction fails only when `--enforce-thresholds` is passed.
- Moved generated benchmark metadata to `target/criterion/benchmark_metadata.json`.
- Stabilized page-recycling test assertions under reusable segment state.
- Removed benchmark-summary test-build dead-code warning for the metadata output path.
- Centralized allocation initialization and free poisoning through inlined `AllocPolicy` helper functions so standard and secure policy routes remain monomorphized while avoiding duplicated unsafe write blocks.
- Serialized allocator integration tests that mutate global segment-pool state so purge telemetry assertions remain deterministic under the default parallel test harness.
- Replaced raw segment owner pointers with a transparent `SegmentOwner` permission token, separating ownership identity from segment metadata while preserving pointer-sized layout and comparison cost.
- Removed the allocator-level incoming free queue and routed re-entrant local frees through the existing page-local atomic queue, reducing `ThreadAllocator` state and eliminating the remaining owner-token cast.
- Added value-semantic coverage proving re-entrant local frees enqueue to the page-local atomic queue and reclaim back into the page free list.
- Completed backend-specific segment-pool typing through `HasSegmentPool`, including backend-typed arena telemetry and benchmark call sites.
- Added a saturated threaded small-allocation benchmark group that keeps the same worker topology while increasing per-command allocation work to isolate allocator throughput from bounded-channel coordination overhead.
- Fixed backend-specific `LocalAllocatorSelector` generation so each backend implementation owns distinct thread-local allocator and re-entrancy state.
- Added page-refill telemetry and deferred owned-segment recycle sweeps until the current segment has no unsliced pages, reducing unnecessary cold-path scans during fresh page refills.
- Replaced the scheduler-sensitive historical threaded baseline gate with the saturated threaded benchmark row while keeping the historical row in allocator comparison reports.
- Replaced benchmark-runner panic assertions and unwrap/expect calls with explicit benchmark failure diagnostics.
- Documented safety contracts for benchmark unsafe operations and allocator policy byte-initialization helpers.
- Made CUDA unified-memory dynamic initialization race-free with a three-state gate, bounded registry tests, and host fallback when registry capacity is exhausted.
- Updated README architecture notes for page-local remote-free routing and CUDA fallback semantics.
- Replaced backend peak-mapping telemetry compare-exchange loop with `fetch_max`, documented relaxed counter semantics, and added value-semantic telemetry tests.
- Changed `MemoryBackend::deallocate` to return a release-success boolean; `MemoryBackendWrapper` now defers `current_mapped_bytes` decrements to confirmed OS release and routes failures through a `record_unmap_failure` path that only increments the call counter. Propagated through unix, windows, CUDA, and the `mnemosyne-local` test backend.
- Changed arena purge accounting to count only confirmed backend releases and retain unreleased segments in the pool when release fails.
- Marked `MemoryBackend::deallocate` as `#[must_use]`, propagated huge-allocation release status through `deallocate_large_or_huge`, and retained full-pool segment mappings when direct backend release fails.
- Documented the huge-allocation user-pointer/metadata-slot layout derivation, validated power-of-two alignments before backend allocation, added `debug_assert!` checks for pointer alignment, reserved-prefix containment, and payload mapping bounds, and pinned the contract with alignment-grid and invalid-alignment tests.
- Rejected huge allocation alignments above `SEGMENT_SIZE` to preserve zero-copy free classification by segment rounding or metadata-slot lookup without adding a side registry.
- Rejected invalid direct `thread_alloc` alignments before size-class or arena routing, and made `allocate_large_or_huge` reject zero alignment.
- Rejected zero-size allocation requests at global, local, and arena allocation entry points.
- Documented the small-free classifier invariant in `thread_free` and added `debug_assert!` checks for `page_index < PAGES_PER_SEGMENT`, `page.block_size > 0`, and block-stride aligned offset; pinned the contract with `small_alloc_returns_block_aligned_ptr_outside_metadata_page` across 8 B–1 KiB requests.
- Added `MAX_ALLOC_SIZE` and rejected direct allocation requests whose payload or backend mapping requirement exceeds the pointer-offset-safe allocation bound.
- Split `thread_alloc_layout` from direct `thread_alloc` so Rust `Layout`-validated global allocator calls keep a monomorphized hot path without repeated power-of-two validation.
- Released live allocations and serialized shared-state local allocator integration tests so benchmark and unit verification run against deterministic allocator state.
- Extracted `is_valid_alloc_request` and `is_valid_layout_alloc_request` `const fn` predicates in `mnemosyne-core::validation`, replacing per-clause `size`/`align` checks in `thread_alloc`, `thread_alloc_layout`, and `allocate_large_or_huge` with a single zero-cost validation surface.
- Reduced the huge-allocation backend mapping size to `size + alignment + SEGMENT_ALIGN + PAGE_SIZE`, dropping the previous `2 * SEGMENT_SIZE` slack reservation that wasted ~2 MiB − 64 KiB per huge mapping. Pinned by `huge_allocation_consumes_tight_mapping_size` which asserts the exact mapped-byte delta via backend telemetry.
- Removed the dead `Page::segment` back-pointer field and unused `Page::is_empty` helper, shrinking `Page` from 72 to 64 bytes (one cache line on 64-bit targets), saving 256 bytes per segment metadata and 32 stores per fresh segment initialization. Pinned by `page_struct_size_stays_within_one_cache_line`.
- Documented the source-controlled baseline versus generated `target/criterion` artifact boundary in `allocator_baseline_metadata.md` and `allocator_comparison.md`, recording which local-allocator optimizations the baseline pre-dates.
- Augmented bare `assert!(expr)` invocations in workspace tests with value-semantic diagnostic messages that name the violating operand or telemetry counter on failure; no assertion was relaxed.
- Replaced bare test `unwrap()` calls with contextual `expect()` diagnostics and serialized arena allocation telemetry tests so exact mapped-byte assertions are deterministic under the parallel test harness.
- Documented the `size_to_class(0)` zero-size mapping contract and added boundary-walking coverage that verifies every consecutive size-class transition (including the four piecewise jump points at 128/129, 512/513, 2048/2049, and 8192/8193) is exact.
- Extracted `try_reclaim_and_allocate` `#[inline(always)]` helper that folds the three "drain `thread_free` → record telemetry → pop free block → bump alloc_count" sites in `ThreadAllocator::alloc` and `alloc_cold` into a single routine; hot-path codegen is preserved by monomorphization.
- Added value-semantic messages to production `debug_assert!` invariant checks while preserving release-mode zero-cost behavior.
- Refreshed selected Mnemosyne threshold-gated Criterion rows after the remote-free helper refactor; full broad Criterion filters are tracked for follow-up because they exceeded the local command cap.
- Replaced the unsupported `--quick` benchmark invocation with an explicit bounded Criterion smoke configuration in `allocator_bench`.
- Added eleven compile-time `const _: () = assert!(...)` items across `mnemosyne-core::constants` and `mnemosyne-core::size_class` pinning power-of-two layout sizes, `SEGMENT_ALIGN`/`PAGE_ALIGN` agreement, `PAGES_PER_SEGMENT * PAGE_SIZE == SEGMENT_SIZE`, `MAX_SMALL_ALLOC_SIZE <= PAGE_SIZE`, `MAX_ALLOC_SIZE >= SEGMENT_SIZE`, `NUM_SIZE_CLASSES > 0`, and the size-class schedule endpoints. Constant drift now produces a compile error.
- Made local-free full-page reactivation conditional on `unlink_full_page` finding and removing the page from the full-list, preventing stale or already-unlinked pages from being inserted into the active-page list.
- Refreshed the source-controlled selected Mnemosyne benchmark baseline from the bounded Criterion smoke harness and synchronized the baseline metadata.
- Confirmed `thread_free` owner-token checks use `LocalAllocatorSelector::get_allocator_ptr`, avoiding an allocator-cell borrow for the pointer comparison before the local-free mutation path.
- Added jemalloc as a target-gated allocator benchmark comparator and extended `allocator_comparison.md` with Jemalloc columns. Windows GNU reports `N/A` for jemalloc rows because `tikv-jemallocator` requires a linkable native static jemalloc library on the active target.
- Extracted `unlink_page_from_list` `#[inline]` helper that consolidates three duplicated singly-linked page-list walks in `unlink_full_page` and `unlink_page`; the helper takes the list head slot by mutable reference, returns the found-status as a bool, and is inlined at every call site for unchanged release-mode codegen.
- Added Linux `MADV_HUGEPAGE` advisory hint in `UnixBackend::allocate` for mappings that are at least one full `SEGMENT_SIZE` (2 MiB) and a multiple thereof; lets the kernel back each 2 MiB segment with a single transparent huge page entry, halving TLB pressure on segment-metadata accesses. The advice is purely advisory and ignored on kernels without THP support. Non-Linux Unix targets compile a stub.
- Added `MemoryBackend::page_reset(ptr, size) -> bool` trait method with a default `false` impl. Implemented on `UnixBackend` via `MADV_DONTNEED` (Linux) and `MADV_FREE` (macOS/FreeBSD), and on `WindowsBackend` via `VirtualAlloc(MEM_RESET, PAGE_READWRITE)`. `MemoryBackendWrapper` records `page_reset_calls` and `page_reset_bytes` telemetry without touching `current_mapped_bytes` since the virtual mapping stays committed. Counters surface in `BackendMemoryStats` and `mnemosyne::MemoryStats`.
- Added `mnemosyne_arena::reset_segment_pool` and the public `mnemosyne::reset()` / `reset_generic<B>()` APIs that drop the physical backing of every retained free segment while keeping them cached for reuse. Records `reset_calls` and `reset_segments` on `GlobalSegmentPool`; counters surface in `ArenaMemoryStats` and `mnemosyne::MemoryStats`. Complements `purge()` as a lighter-weight RSS-reduction knob.
- Added `MemoryBackend::make_guard(ptr, size) -> bool` trait method with a default `false` impl. Implemented on `UnixBackend` via `mprotect(PROT_NONE)` and on `WindowsBackend` via `VirtualProtect(PAGE_NOACCESS)`. `MemoryBackendWrapper` records `guard_install_calls` and `guard_install_bytes` telemetry without touching `current_mapped_bytes` since the mapping stays reserved. Counters surface in `BackendMemoryStats` and `mnemosyne::MemoryStats`.
- Added an opt-in `mnemosyne-arena/segment-tail-guards` feature with `SEGMENT_TAIL_GUARD_SIZE = 4 KiB` (compile-time `is_power_of_two` and `<= SEGMENT_ALIGN` checks). When enabled, `allocate_segment` installs a `PROT_NONE` / `PAGE_NOACCESS` guard at `aligned_addr + SEGMENT_SIZE` on every fresh OS-backed segment. The default feature set leaves the install disabled so benchmarked allocator paths keep zero guard-install overhead.
- Extended `memory_report` with page-reset, guard-install, reset-segment, and reset-call telemetry columns plus a `reset_after` phase before purge.
- Stabilized the reset integration test around the real invariant: reset must not reduce retained segment count, while process-wide retained segments may increase when other thread-local allocators return segments.
- Marked `size_to_class` and `class_to_size` as `#[inline(always)]` so allocator hot paths receive cross-crate mapper bodies under monomorphization.
- Moved secure-policy small-free poisoning after small-page classification so poisoned frees reuse the classifier's page metadata lookup.
- Refreshed `allocator_comparison.md`; the current run reports Mnemosyne small cycle latency at `12.975 ns` and saturated threaded small cycles at `201.364 us`.
- Added `mnemosyne::usable_size(ptr)` (re-exported from `mnemosyne_local`) that returns the allocator's actual reservation for a previously-allocated pointer: the size-class block size for small allocations, the payload remainder for huge allocations, and 0 for null. Mirrors `mi_usable_size` / `malloc_usable_size` from mimalloc and glibc/jemalloc.
- Added `Usable size latency` Criterion coverage for Mnemosyne, mimalloc, snmalloc, and target-gated jemalloc, and included those rows in generated allocator comparison reports.
- Optimized `usable_size` small-allocation classification by reading the target page block size before the huge-allocation metadata fallback.
- Overrode `GlobalAlloc::realloc` on `Mnemosyne` and `MnemosyneAllocator<P, B>` to consult `usable_size(ptr)` and return the same pointer unchanged when the new size fits inside the existing size-class block. Secure policies keep replacement allocation on growth so new bytes are zero-initialized.
- Added `Realloc latency` Criterion coverage for within-class and cross-class realloc cycles across Mnemosyne, mimalloc, snmalloc, and target-gated jemalloc.
- Added `Usable size query latency` Criterion coverage that isolates raw usable-size metadata lookup from allocation/deallocation cost.
- Added `Allocator allocation latency` Criterion coverage with drop-guard cleanup to isolate allocation cost from deallocation cost.
- Added `std::alloc::System` allocator comparator rows and System ratio columns to generated benchmark reports for portable allocator-operation groups.
- Optimized `thread_free` by classifying small frees from the target page block size before the huge-allocation fallback and by deriving the owner-token comparison from the existing allocator TLS access.
- Added `Allocator deallocation latency` Criterion coverage that allocates during setup and measures only deallocation across Mnemosyne, System, mimalloc, snmalloc, and target-gated jemalloc.
- Removed the dead `Page::local_free` metadata field and its allocation fast-path branch; local frees already return blocks directly to `Page::free` and re-entrant/cross-thread frees use `Page::thread_free`.
- Added a small-realloc size-class proof fast path so standard-policy realloc returns the same pointer without a `usable_size` metadata query when the old `Layout` already proves the existing small size class covers the new request.
- Added a current-segment marker to segment metadata so same-thread frees on the active segment return blocks to the page free list without taking the allocator `RefCell` mutation path.
- Added a combined allocator guard selector so small allocations clear the TLS re-entrancy guard inside the allocator access path instead of performing a separate TLS lookup.
- Replaced the piecewise `size_to_class` hot-path arithmetic with a compile-time lookup table while preserving the zero-size mapping contract and existing boundary coverage.
- Replaced thread-local allocator `RefCell` access with guarded `UnsafeCell` access under the existing per-thread allocation flag, removing dynamic borrow checks from allocator hot paths while keeping re-entrant access routed through existing fallback paths.
- Added `benchmark_variance.csv` generation to `benchmark_summary`, recording Criterion mean confidence intervals, relative CI width, and unstable-row classification for variance-aware optimization decisions.
- Fixed `usable_size` over-report for huge allocations: now uses `segment.raw_alloc_ptr + huge_size - ptr` as the suffix length instead of `segment_ptr + huge_size - ptr` (where `segment_ptr = aligned_addr` could sit up to `SEGMENT_ALIGN - 1` bytes past the actual OS mapping boundary). The same fix applies to `thread_free`'s `SecurePolicy` poisoning size on the segment-aligned and fallback huge-allocation paths. Pinned by `usable_size_does_not_over_report_past_mapping_end_for_huge_allocations`.
- Extracted `Segment::huge_mapping_suffix_from(user_ptr) -> usize` helper that centralizes the `raw_alloc_ptr + huge_size - ptr` derivation. All four prior consumers (`usable_size` segment-aligned, `usable_size` fallback, `thread_free` `SecurePolicy` poison on both huge-allocation branches) route through the helper, making the over-report bug class structurally impossible to reintroduce.
- Documented realloc slow-path copy bounds: replacement realloc copies only the caller-initialized `min(layout.size(), new_size)` bytes, not allocator size-class slack.
- Documented the `realloc` slow-path copy-length contract on both `Mnemosyne` and `MnemosyneAllocator<P, B>`: copy is `min(layout.size(), new_size)` because bytes beyond `layout.size()` are size-class slack the user never initialized. Pinned by `test_realloc_does_not_copy_past_layout_size`.
- Collapsed the per-thread allocation guard and allocator cache into one `LocalAllocatorSlot<B>` TLS key. This preserves the guarded `UnsafeCell` aliasing contract while reducing small allocation and free owner-token lookup overhead. The refreshed Windows comparison reports Mnemosyne saturated threaded small cycles at `69.874 us`, versus mimalloc `64.662 us`, system `361.401 us`, and snmalloc `262.669 us`.
- Rejected forced `AtomicFreeList` inlining after measurement showed it traded a cross-thread handoff improvement for a saturated threaded cycle regression; the atomic queue keeps ordinary cross-crate inlining hints.
- Rejected `thread_local!` const initialization for the allocator slot after measurement showed the same saturated threaded regression pattern despite faster non-saturated rows.
- Added all-size-class `usable_size` lower-bound coverage and rejected separate owner-token TLS routing after measurement showed regressions in cycle latency, cross-thread handoff, and saturated threaded cycles.
- Added `usable_size_never_under_reports_across_every_size_class` exhaustive lower-bound test covering every small size class at its lower boundary and class max, bracketing `usable_size` from both sides alongside the existing over-report guard.
- Extracted `realloc_copy_grow<A: GlobalAlloc>` shared slow-path helper; `Mnemosyne::realloc` and `MnemosyneAllocator<P, B>::realloc` now route their allocate/copy/free round trip through one monomorphized function, consolidating the copy-length contract into a single rustdoc block.
- Marked the shared realloc slow-path helper `#[inline(always)]` after focused Criterion rows improved Mnemosyne realloc latency to `5.523 ns` for `within_class_24_to_32` and `12.932 ns` for `cross_class_32_to_64`.
- Rejected a <=128-byte direct realloc-capacity shortcut after it failed to beat the accepted within-class realloc point estimate and reported an allocator-cycle regression.
- Added the `mnemosyne-c-shim` crate exposing `malloc`/`free`/`calloc`/`realloc`/`aligned_alloc`/`posix_memalign`/`malloc_usable_size` as `extern "C"` (`lib` + `cdylib`), routing to the thread-local allocator under `StandardPolicy`. The cdylib can be `LD_PRELOAD`ed or DLL-injected to interpose the C allocator. The shim's `realloc` copies `min(usable_size, new_size)` to match C semantics (no tracked request size), distinct from the Rust path's `layout.size()` bound. Covered by 11 regression tests.
- Rejected deferred remote-free telemetry accounting and forced `Page::reclaim_thread_free` inlining after focused Criterion rows showed threaded or cross-thread regressions.
- Rejected forced `usable_size` inlining after focused Criterion rows regressed allocator cycle, combined usable-size, and raw usable-size query latency.
- Rejected a Layout-proven small-allocation entry split after it improved allocation-only small latency but regressed retained small allocation cycles and historical threaded small cycles.
- Serialized backend telemetry tests that mutate process-wide mapping counters, making the workspace test gate deterministic without changing production telemetry semantics.
- Added `crates/mnemosyne-c-shim/include/mnemosyne.h` C declaration header matching the seven exported shim symbols, with per-function contract documentation, so C/C++ consumers have a ready prototype file.
- Rejected compact `Page` counter layouts after 48-byte metadata experiments regressed saturated threaded cycles and usable-size latency.
- Centralized the 16-byte minimum small-block size as `MIN_BLOCK_SIZE` and routed size-class plus alignment-threshold logic through it.
- Added `smallest_class_page_saturates_without_duplicate_or_early_refill`, a runtime witness that a full 4096-block 16-byte page reaches `alloc_count == max_blocks` with distinct non-null pointers and refills cleanly past saturation.
- Removed the redundant `layout.size() == 0` guard from `Mnemosyne::alloc` and `MnemosyneAllocator::alloc`; `thread_alloc_layout` already rejects zero-size through `is_valid_layout_alloc_request`, so the GlobalAlloc hot path drops one branch and the zero-size contract lives in a single place.
- Rejected removing `MAX_ALLOC_SIZE` from the Layout-validated allocation predicate after focused benchmarks improved cycle and combined usable-size rows but regressed allocation-only and historical threaded small-allocation rows.
- Switched the `ALLOCATOR_SLOT` thread-local to the `const {}` initializer form so the compiler emits the const-init accessor (omitting the per-access lazy-init guard branch). Idiomatic stable-Rust form; behavior unchanged, all tests green. Not benchmark-claimed — the local measurement environment is too contended for reliable hot-path arbitration.
- Documented Mnemosyne's research foundations in the README: a table mapping each implemented technique to its source (mimalloc free-list sharding MSR-TR-2019-18, snmalloc message-passing ISMM 2019, jemalloc decay, hardened_malloc/Scudo guard pages) and an honest performance-positioning paragraph noting the single-threaded small-alloc gap to mimalloc is localized to the thread-local accessor and gated on a clean benchmark environment.
- Made branded heap containers allocation-free for zero-sized element types: `BrandedBox<T>` uses a dangling pointer and only runs `T`'s destructor when `size_of::<T>() == 0`, while `BrandedVec<T>` uses `usize::MAX` sentinel capacity, checked length growth, and no backing segment. Also changed `BrandedVec` non-ZST growth to use checked capacity doubling before layout construction.
- Extended the branded heap ZST contract to the primitive API: `BrandedHeap::alloc_init::<T>` now succeeds without allocation for zero-sized `T`, while `free` and `free_uninit` skip raw allocator deallocation for ZST branded blocks and still run destructors where required.
- Made `BrandedHeap::realloc` ZST-aware: zero-sized source blocks no longer flow through usable-size, byte-copy, or raw-free logic, so ZST-to-nonzero realloc allocates only the destination block and ZST-to-zero realloc consumes and drops the value without allocator traffic.
- Fixed `BrandedVec::new::<ZST>` capacity reporting: it now installs the same `usize::MAX` sentinel as `with_capacity`, preserving `len <= capacity` after allocation-free ZST pushes.
- Made `BrandedVec::into_boxed_slice` attempt an explicit allocate-copy-free shrink when `capacity > len`, so successful replacement no longer retains the original oversized allocation through the standard-policy same-pointer realloc fast path while allocation failure preserves the original buffer.
- Added a compile-time `AllocPolicy::RANDOMIZE_ALLOCATION` flag and wired secure/hardened policies through seeded page free-list permutations while leaving `StandardPolicy` on the existing lazy bump path.
- Routed `MnemosyneHeap` and `BrandedHeap` small-allocation paths through the canonical `ThreadAllocator::alloc_class` implementation, removing duplicated active-page pop/bump logic while preserving static policy dispatch.
- Restored the retained same-pointer shrink contract in `thread_realloc` by using `small_realloc_fits_existing_class` when `new_size <= layout.size()`.
