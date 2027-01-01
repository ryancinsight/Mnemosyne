# mnemosyne-memory-core

Core types, constants, size classes, and synchronization primitives for the
[Mnemosyne](https://github.com/ryancinsight/mnemosyne) allocator. The library
name is `mnemosyne_core`; the crates.io package is `mnemosyne-memory-core`.

Core enables standard-library support by default. Standalone consumers
without a standard library can disable the default features. Cargo unifies
features across dependencies, so verify that no other dependency enables
Core or Themis standard-library support for the same target.

```toml
[dependencies]
mnemosyne-memory-core = { version = "0.10.0-alpha.1", default-features = false }
```

## Fixed storage

A freestanding application supplies the platform allocator. Core owns
the region, initialization and release. Hosted applications use the
Memory bindings to allocate through Mnemosyne even when a different
allocator owns the process heap.

```rust
use mnemosyne_core::region::RegionSlice;
let data = RegionSlice::<usize>::from_fn(3, |i| i * i);
assert_eq!(&*data, &[0, 1, 4]);
```

The minimum-version CI job checks Core on `aarch64-unknown-none`. The
allocator facade and its thread-local caches still require `std`.

## Contents

- `policy` — the `AllocPolicy` sealed trait and its zero-sized implementations
  (`StandardPolicy`, `SecurePolicy`, `HardenedPolicy`). Policy selection is a
  type parameter, so the unused branch is dead code at compile time.
- `types` — `Page`, the free-list types, and `AtomicFreeList`, the page-local
  lock-free cross-thread free queue. `Page` is pinned to exactly one 64-byte
  cache line by a layout test.
- `size_class` — size-class derivation shared by every allocation path.
- `validation` — `is_valid_alloc_request` and `is_valid_layout_alloc_request`,
  the two `const fn` predicates every allocation entry point routes through, so
  `MAX_ALLOC_SIZE` and the alignment rules have one definition.
- `constants` — segment and page geometry (2 MiB segments, 64 KiB pages).
- `sync`, `loom_shim` — synchronization primitives, swappable for loom's
  model-checked equivalents under `cfg(mnemosyne_loom)`.
- `abort` — the single authoritative corruption sink.

This crate defines the `MemoryBackend` contract but implements no backend; see
`mnemosyne-backend`.

Licensed under MIT OR Apache-2.0.
