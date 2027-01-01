# Mnemosyne 1.0.0 readiness audit and patch roadmap

- Date: 2026-12-21
- Basis: `main` at [`34b4442`](https://github.com/ryancinsight/mnemosyne/commit/34b4442) (#395)
- Supersedes the retired sprint table in [`backlog.md`](../backlog.md#mnemosyne-stable-qualification),
  which planned from Memory 0.10.2. [ADR 0014](adr/0014-release-scope-1-0.md) keeps the milestone
  names; this file carries the version ladder.

## Where Mnemosyne stands

| Package | crates.io | `main` manifest | 0.13 cohort target |
| --- | --- | --- | --- |
| `mnemosyne-memory` (facade) | 0.12.0 | 1.0.0-rc.1 | 0.13.0 |
| `mnemosyne-memory-core` | 0.4.0 | 1.0.0-rc.1 | 0.5.0 |
| `mnemosyne-backend` | 0.6.2 | 1.0.0-rc.1 | 0.7.0 |
| `mnemosyne-prof` | 0.3.0 | 1.0.0-rc.1 | 0.4.0 |
| `mnemosyne-hardened` | 0.3.0 | 1.0.0-rc.1 | 0.4.0 |
| `mnemosyne-arena` | 0.9.0 | 1.0.0-rc.1 | 0.10.0 |
| `mnemosyne-decay` | 0.5.0 | 1.0.0-rc.1 | 0.6.0 |
| `mnemosyne-local` | 0.9.0 | 1.0.0-rc.1 | 0.10.0 |
| `mnemosyne-heap` | 0.9.0 | 1.0.0-rc.1 | 0.10.0 |
| `mnemosyne-c-shim` | 0.3.5 | 1.0.0-rc.1 | 0.4.0 |
| `mnemosyne-build-util` | 0.2.1 | 0.2.1 | 0.2.1 (unchanged) |

`main` was relabelled `1.0.0-rc.1` in #364 without a publish, so the 0.13.0
breaking cohort and 19 merged fix PRs since (#365 to #395, including a
safe-code out-of-bounds write, uninitialised `&T` construction and
`LD_PRELOAD` TLS recursion) are not on crates.io. Consumers on git
dependencies that require `0.11.0` (hermes, hyperion, proteus, tyche) break on
their next lock refresh.

### What passes today (verified on `34b4442`)

- `cargo build` / `cargo test --workspace --locked`: 603 passed, 0 failed, 1 ignored.
- `cargo clippy --workspace --all-targets [--all-features] -- -D warnings`, warning-denied `cargo doc`.
- `cargo +1.95 check --workspace --locked` (declared MSRV).
- `cargo publish --dry-run --locked` for all ten cohort crates together, in dependency order.
  `themis` and `melinoe` git dependencies package as registry requirements and
  resolve to crates.io `themis-topology` 0.11.6 and `melinoe` 0.10.2, so the old
  `MNEM-PROVIDER-PUBLISH-1` blocker is clear.
- Hosted CI: Loom, ThreadSanitizer, ASan fuzz, native `aarch64` (Miri SB/TB still running on `34b4442` at writing).
- `cargo semver-checks` against crates.io: the only breaks are the ones the
  0.13.0 cohort already records (`Page`/`Segment` alignment in core,
  `fast_path_cache` and `register_current_allocator_ptr` removal in local).

### Why the API is not ready to freeze

A 1.0 freeze now would lock in these, each of which is breaking to fix later:

1. **0.x dependency types in the public API.** `melinoe` 0.10 tokens and permit
   bounds sit on every branded `Heap`, `TieredHeap`, `BrandedBox` and
   `BrandedVec` method and are re-exported by the facade; `themis` 0.11
   `NumaNodeId`, `MemoryTier` and `PlacementHint` are re-exported and appear in
   pub fields and errors; `aequitas` 0.12 `Information`/`Byte` are re-exported
   from core. Any minor bump of those providers would force a Mnemosyne major.
2. **Allocator internals are public.** Every core module is `pub mod` with glob
   re-exports; `Segment` (13 pub fields), `Page` (11) and `ThreadAllocator` (17)
   expose layout; `pub static` option atomics bypass `set_options` clamping;
   raw Linux `mbind` plumbing and backend `cuda` test helpers are public.
3. **Traits that should be closed are open.** `AllocPolicy` and
   `HasSegmentPool` are "sealed" through a reachable `private::Sealed`;
   `MemoryBackend` is a safe, unsealed trait the allocator trusts for memory
   safety; local's selector and TLS traits are unsealed.
4. **No `#[non_exhaustive]`** on `MemoryStats` (29 pub fields),
   `MnemosyneOptions`, `BackendMemoryStats`, `ThreadAllocatorStats`,
   `HugePoolStats`, `TierSelection`, `SegmentRelease`, `DeallocPath` and others.
5. **Test hooks ship in the public surface**: `reset_profiler_for_testing`
   (also exported from the C shim), `reset_options_for_testing`, the hidden
   `internal` module and the `dealloc-probe` module.
6. **Panics reachable from allocation paths**, where unwinding out of
   `GlobalAlloc` is undefined behaviour: `mnemosyne-local`
   `local_alloc/page/allocation.rs` slow path, two `no_std` `panic!` in arena
   `arena.rs`, three in `core::types::segment::header::huge_mapping_suffix_from`, the decay
   thread spawn, and prof stack interning.

Packaging gaps: no `LICENSE-MIT`/`LICENSE-APACHE` files; `windows-sys` 0.61
against 0.101; benchmark-only `criterion` 0.5 and `tikv-jemallocator` 0.6
against 0.8; workspace floors `eunomia` 0.13.0 (0.13.8 out), `themis` 0.11.1,
`melinoe` 0.10.0.

## Release rules for this ladder

- Additive or fix-only change: patch. Breaking change before 1.0: the next
  minor, batched so each minor publishes once.
- The [release caller](../.github/workflows/rust-release.yml) omits
  `cohort-json`. Each push to main and the daily 06:10 UTC schedule can
  publish eligible missing workspace versions, including prereleases and
  versions left pending by earlier changes. Even a documentation merge
  can trigger publication. Review the full pending set and obtain release
  authorization before merging. Keep unapproved versions off main.
- Under [Atlas ADR 0068](https://github.com/ryancinsight/atlas/blob/e8830407d7086bcb142a0cfa309041555a1faced/docs/adr/0068-publish-on-version-change.md),
  an explicit map limits selection to the named package versions and
  `'{}'` selects none. Selection alone does not establish publication.
  Check packaging, SemVer, registry receipts and the corresponding
  `crate-<package>-v<version>` releases, including after partial failures.
- Every PR: competing-PR and monomorphization check, an independent review
  before merge, latest published dependencies, fixes at the root crate.
- `1.0.0-beta.1`, each `1.0.0-rc.N` and `1.0.0` publish only on the owner's explicit approval.

## Roadmap

Versions name the facade (`mnemosyne-memory`); component packages move with
the cohort numbers in the table above and take a patch only when they change.

### 0.13.x — ship what is on `main`

| Version | Change | Exit |
| --- | --- | --- |
| 0.13.0 | Relabel the unreleased `1.0.0-rc.1`/`rc.2` cohort to the 0.13.0 cohort numbers; switch `themis`/`melinoe` to registry dependencies; raise floors to the newest releases (`eunomia` 0.13.8, `themis-topology` 0.11.6, `melinoe` 0.10.2, `windows-sys` 0.101) and refresh the lock. Arm the cohort in the same release PR. tyche #236 and metis #736 require `1.0.0-rc.1` git versions; retarget them in the same window. | Ten crates published; fresh registry consumer builds; semver gate green. |
| 0.13.1 | #393 `AlignedVec::reserve` ZST overflow and #394 profiler reset race (left to the in-flight series that filed them; taken here only if no PR appears). | Regression tests; Miri on the touched paths. |
| 0.13.2 | No panic on allocation paths: route the listed `expect`s through `abort_on_corruption`, return errors where a caller can recover without changing a public signature (signature changes go to 0.20.0), deny `clippy::expect_used` in library code. | Clippy deny passes; fault-injection test for each former panic site. |
| 0.13.3 | Backend Unix syscalls from `libc` (`MAP_ANON`, `MAP_PRIVATE`, `off_t`, `mmap`) instead of hand-written cfg tables, fixing Hurd, QNX, VxWorks and riscv32 glibc; ABI tests assert against `libc`. | Cross-target `cargo check` matrix; constant tests compare with `libc`. |
| 0.13.4 | One errno helper and one cached `os_page_size` in core (errno in backend, arena and c-shim; page size in arena and c-shim; arena keeps `os_page_size` as a re-export); the shim's page size is cached. Dropping the shim `free` path's `ErrnoGuard` moves to 0.14.1: it needs every call `free` can reach (backend `madvise`/`munmap`, TLS, decay start-up) shown to preserve `errno` first. | errno and page-size tests; `valloc` no longer calls `sysconf` per request. |
| 0.13.5 | One cold `abort_on_corruption` sink for the eleven inline `abort()` blocks; `Mnemosyne` forwards to `MnemosyneAllocator<StandardPolicy>` instead of repeating the `GlobalAlloc` body. | Code-size and allocation benchmarks no worse; tests pass. |
| 0.13.6 | Deprecate everything 0.16.0 and 0.19.0 remove (arena `checked_align_up`, local compatibility re-exports, slice-duplicate `AlignedVec`/`AlignedBuf` methods, facade `Cuda*` and `LEMIRE_DIV_SHIFT` re-exports, test hooks outside a `test-hooks` feature), with replacements named. Re-exports are deprecated through deprecated wrapper items (const, fn, type alias), since `#[deprecated]` on `pub use` warns no one. As shipped: the `tls_slot` trait re-exports get a doc notice only (no stable trait alias, and a wrapper trait would break existing `impl`s); no `AlignedBuf` method repeats a slice method exactly, so none is deprecated; `test-hooks` features land in prof and local now, so 0.16.0 only drops the ungated paths; the local `internal` module stays (heap and the facade build on it; 0.17.0 curates it), and prof's `on_alloc`/`on_free`/`has_free_work` are allocator call-ins, not test hooks. | `cargo doc` shows every replacement; consumers warned one release ahead. |

### 0.14.x — patches on the 0.14 line

0.14.0 (#408, #414, #415) moved the public byte quantities to Aequitas 0.14
ahead of the planned sealing minor, so the patches planned as 0.13.7 and 0.13.8
ship on the 0.14 line and sealing takes the last breaking minor.

| Version | Change | Exit |
| --- | --- | --- |
| 0.14.0 | Align the public byte quantities with Aequitas 0.14 (#408). | A fresh registry consumer resolves one Aequitas version and passes exact byte conversions. |
| 0.14.1 | Ship what is on `main`: backend `munmap`/`madvise`/`mprotect` keep the caller's `errno` (#416); arena huge-page advice only for filled chunks and cached mappings reused by what they can hold, with core's provided `MemoryBackend::allocate_unadvised`/`advise_huge_pages` (#417). Close the shim `free` errno audit: the guard stays, because `free` runs any profiler free hook the program registers and can wait on the profiler's sample lock (a contended futex wait sets `errno`), and neither promises to keep it; POSIX.1-2024 requires `free` to keep it. The guard is one `errno` load and compare per owned `free`. | Cohort published; semver gate green; a shim test shows `free`, `free_sized` and `free_aligned_sized` keep `errno`. |
| 0.14.1 qualification (no release) | Apollo worker scratch retention (MN-SCRATCH-RELEASE-2026-09-03) and the Miri stress bound (MN-MIRI-STRESS-BOUND). | Second pass allocation-free; paired retention probe. Done 2026-12-26 in tests and docs only, so nothing is published and the next release keeps 0.14.2. |
| 0.14.1 qualification (no release) | Close the rescue items (MN-RESCUE-QUEUE, -REFS, -PRS) and retire the stale backlog sprint table. | Each rescue hunk ported or rejected with a reason. Done 2026-12-26 in tests and docs only (the build-util directive tests, ADR 0012's citation of #223), so nothing is published; deleting the four `rescue/*` branches waits for the owner. |
| 0.14.2 | Benchmarks on `criterion` 0.8 and `tikv-jemallocator` 0.8; quiet-host comparison and retained-memory report (AR-4, MNEM-TAGGED-POOL-PACK-1). | Repeatable rows with no regression against 0.12.0. Dependencies moved 2026-12-26 to criterion 0.8.2, tikv-jemallocator 0.8.0, mimalloc 3.7.3 and snmalloc-rs 0.7.6; the harness is private, so nothing is published. The quiet-host comparison still waits for a quiet host (AR-4). |

### 0.15 to 0.22 — one breaking change per minor

Each breaking change ships as its own minor, published on its own, so
consumers move one small step at a time; the patches after each minor carry
qualification work and any fixes the new line needs. Each minor runs
`cargo semver-checks`, and consumers that break get their migration in the
same window (kwavers-core is the one known direct break: it moves five
packages together).

| Version | Change | Exit |
| --- | --- | --- |
| 0.15.0 | `#[non_exhaustive]` on stats, options and growth-prone enums, with constructors or builders where callers build them. | Consumers build through constructors. |
| 0.15.1 | Stability policy for `memory_stats_json`. | Documented format and a golden test. |
| 0.16.0 | Test hooks behind a `test-hooks` feature (no C export of the profiler reset); `cuda` modules behind the feature; private option statics. | Default build exports no test hook. |
| 0.16.1 | C ABI symbol list, header and ABI tests per supported libc. | ABI tests in CI. |
| 0.17.0 | Curated core surface: private modules with explicit re-exports, accessors in place of `Segment`/`Page`/`ThreadAllocator` pub fields, private raw NUMA plumbing. | Public item count down; consumers build. |
| 0.17.1 | Atlas row 0.2.7: alignment, ownership, reclamation and failure rollback under real Moirai and Apollo callers. | Rollback tests pass in both consumers at the 0.17 pins. |
| 0.18.0 | Provider types at the seam: Mnemosyne-owned `NumaNodeId`, tier and placement types with `From` interop behind a `themis` feature; `aequitas` interop behind an `aequitas` feature; branded API keeps `melinoe` under `branded`, gated on melinoe 1.0 (see blockers). | No 0.x provider type in the default public API except under `branded`. |
| 0.18.1 | Fresh-consumer receipts on the 0.18 line. | Every dependent builds from the registry with no git overrides. |
| 0.19.0 | Remove the 0.13.6 deprecations; one arena purge/deallocate call returning a report instead of six variants; explicit facade re-exports instead of `pub use scratch::*`; facade re-exports the traits its generics are bounded by. | semver-checks lists only the planned removals. |
| 0.20.0 | API shape: `BrandedVec::reserve` returns a real error type; `dump_profile` takes `impl AsRef<Path>`; the same public API on stable and nightly (`nightly_tls`); `kernel_budget` settled with Moirai. | Public API shape reviewed. |
| 0.20.1 | Migration guide 0.12 → 1.0, README/book refresh, `# Errors`/`# Panics` docs enforced. | `missing_errors_doc`/`missing_panics_doc` pass. |
| 0.21.0 | `mnemosyne-hardened`: keep it as a thin policy crate with its own contract, or fold it into the facade and stop publishing it, decided with semver-checks evidence. | Public API inventory complete. |
| 0.22.0 | Real sealing for `AllocPolicy`, `HasSegmentPool`, local selector/TLS traits; `MemoryBackend` becomes an `unsafe trait`. | No downstream impl compiles except through `unsafe impl MemoryBackend`. |
| 0.22.1 | Fresh-consumer receipts on the final 0.x line. | Consumer builds recorded per repo. |

### 1.0 prereleases and stable (each on explicit approval)

| Version | Change | Exit |
| --- | --- | --- |
| 1.0.0-beta.1 | Freeze the Rust API, C ABI, features, MSRV and tier matrix. | API inventory reviewed; no open correctness item. |
| 1.0.0-rc.1 | Exact-artifact rerun of native, Miri/Loom/TSan, benchmark and Atlas consumer gates; RC numbers increment on any code change. | All required gates green on the published artifacts. |
| 1.0.0 | Publish providers-first, then the facade; verify in fresh consumers. | Registry archives, tags and consumer locks agree. |
| 1.0.1+ | Compatible fixes only. | — |

### Blockers outside this repository

- `melinoe`, `themis-topology` and `aequitas` stay in the public API (or behind
  features) and should reach 1.0 before Mnemosyne 1.0, or 0.18.0 moves them
  fully behind non-default features.
- Native Windows and Apple runtime evidence needs owner hardware.
- Licence text: no Atlas member ships `LICENSE-MIT`/`LICENSE-APACHE` in its
  packages; settle it once for the stack in Atlas, then add the files here.
- `rust-lang/miri#2686` (MN-LOCAL-MIRI-UB): record as a tooling limit with the
  Tree Borrows coverage, or wait for the fix.

### Consumer order

Mnemosyne is the lowest provider, so its RC comes before Moirai's and tyche's.
Moirai `main` is also at an unpublished `1.0.0-rc.1`; its own 1.0 plan decides
whether it publishes a 0.x line that requires a Mnemosyne 0.x line first.
Dependents move in this order once a line is on crates.io: Moirai, horae,
proteus; hermes, hyperion, tyche; leto; hephaestus, gaia, athena; apollo,
harmonia, metis; Coeus; asclepius, ritk with helios; kwavers; CFDrs.
