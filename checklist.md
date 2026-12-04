# Checklist

[Atlas v1 dependency backlog and release checklist](docs/atlas-v1-handoffs.md)

## Stable release checklist

Review basis `b7efed9`. Start with published Memory 0.10.2 and Arena 0.7.2,
then take the next applicable patch. The [sprint backlog and per-crate candidate
versions](backlog.md#mnemosyne-stable-qualification) carry the scope and ordering.

### Sprint acceptance

- [ ] **0.10.2 baseline.** Record archive checksum, VCS source, normalized graph,
  non-yanked status and clean resolution for Memory/Arena. Verify Eunomia
  0.10/0.11/0.12 in separate locked consumers with actual typed scratch
  growth, reuse and release. Compare workspace and packaged provider sources.
- [ ] **0.10.3 patch, if needed.** Recheck rescue PRs and refs against main and
  the affected archive. Record disposition per hunk and preserve existing
  review ownership. Reproduce every retained defect before the fix. Verify
  changes to the Loom graph by running all three model suites and checking both
  allocator and fuzz locks plus the isolated lock if #291 lands.
- [ ] **0.11.0 core allocation.** Run the core, arena, local, heap and facade
  [milestone exits](backlog/milestones.md#M-core-allocation). Drive real
  alloc/zeroed/realloc/free traffic over size-class boundaries, zero-size API
  cases, over-alignment, OOM, panic/drop, reentrancy, cross-thread free and owner
  exit. Validate data preservation and ownership on failure and count
  alloc/free/orphan/retained outcomes. Pass real-facade Tree Borrows coverage
  including the profiler frame path, applicable TSan and Loom, and Moirai task
  churn with measured reclamation.
- [ ] **0.11.1 reclamation patch.** Exercise scratch bank/pool reset and release,
  bounded/geometric growth and the live/orphan/huge-pool handoff. Strengthened
  scratch tests detect each listed mutant. Validate profiler totals during TLS
  teardown. Apollo's warmed repeat pass adds zero allocations,
  and retained bytes fall to the documented bound after explicit release.
- [ ] **0.11.2 dependency and consumer patch.** Prove archive-normalized
  provider and optional feature resolution with fresh, pinned consumer locks.
  Exercise Themis fallback, Melinoe branded partitions and Eunomia scalar
  identity on the actual paths. Run the cross-repo handoffs below and attach
  runtime evidence before advancing the applicable pins.
- [ ] **0.12.0 policies and backends.** Run the [policy/backend milestone
  exits](backlog/milestones.md#M-policies-backends) and extend the same
  allocation trace to supported host backends and policy variants. Record
  peak live/mapped/retained bytes, returned bytes and capability/failure
  outcomes. Review build-util and C ABI compatibility and direct-package
  support against the per-crate version targets.
- [ ] **0.12.1 platform patch.** Record native Linux, Windows and macOS
  execution on claimed targets. Exercise guard geometry and telemetry at
  native page sizes, using a pure geometry fixture for additional page sizes.
  Link a wasm32 consumer and inspect its imports. Exercise real CUDA
  allocations, release and completion where claimed, and verify a deterministic
  unavailable-device outcome on a host without CUDA.
- [ ] **0.12.2 distribution and performance patch.** Check normalized archives,
  the publisher's allowlist and trusted-publisher route for all selected
  packages, including build-util. Run clean C and Rust consumers against the
  packaged closure and repeat the quiet-host benchmark/memory measurements.
  A test-only sprint records evidence against the existing exact artifacts.
- [ ] **1.0.0-beta.1.** Approve support and SemVer contracts per publishable
  crate, including defaults, no-default/TLS variants and any supported
  no-std target where applicable. Freeze public types, ownership/ABI and
  platform tiers, pin the release closure and document migration from 0.12.x.
  Record independently reviewed scope for any preview or deferred capability.
- [ ] **1.0.0-rc.1.** Repeat the required gates on the exact candidate commit,
  then exercise consumers against its archives. Run the [Atlas qualification
  criteria](https://github.com/ryancinsight/atlas/blob/17b0124a7548ad81e817284afc5cb115c1d1bc78/docs/parity/repositories.json)
  on the declared scope and record any new RC after a candidate change.
- [ ] **1.0.0.** Meet the [stable milestone exits](backlog/milestones.md#M-1.0)
  and [release scope](docs/adr/0014-release-scope-1-0.md), verify the final
  source/lock diff against the accepted RC, and get approval for the release.
  Run applicable final-source gates, publish upstream first, verify registry
  receipts and test clean consumers with the stable artifacts before advancing
  Atlas pins. Link the releases and migration notes.
- [ ] **1.0.1 maintenance, conditional.** Reproduce any reported 1.0.0
  regression on the original stable graph, ship a compatible fix if needed and
  rerun API/ABI, native and fresh-consumer checks for the affected packages.

### Evidence for each candidate

- [ ] **Source and compatibility.** Record the candidate commit, package
  versions, targets/features, `Cargo.lock` graphs, MSRV (1.95 at the review
  basis), CI links and independent review. Run `cargo fmt --all -- --check`,
  locked strict Clippy, native nextest, doctests and warning-denied rustdoc on
  the supported feature matrix. Compare public APIs against the actual last
  published archive per package. Review C symbol signatures, return values,
  alignment, errno and self-consistent ownership/free behavior via a native
  program and every advertised interposition mode.
- [ ] **Concurrency and safety.** Run the existing required Miri, Loom, TSan,
  SAFETY ratchet and applicable fuzz/property/differential checks. A
  differential trace compares layout/data/failure properties with an
  independent host oracle and checks allocation conservation and zero live-byte
  drift after supported cleanup. Record exact tools, targets, seeds, fuzz
  corpus and results. Record skips and tooling limits separately with their
  alternative evidence, review and remaining risk. Test the shipped path
  whenever the claim is about real allocation.
- [ ] **Performance and memory.** Pair candidate and baseline on the same
  quiet host, toolchain, features and workload. Check small/medium/large cycle
  latency, burst retention, cross-thread handoff, saturated cycles and cache
  eviction with the existing `benchmark_summary --enforce-thresholds` gate
  and repeat-agreement output. Attach raw Criterion data and record peak
  live/mapped/retained bytes, resident memory and reclaimed bytes when the
  workload permits. Investigate missing or unstable rows before judging a
  regression. Use [the baseline metadata](benchmarks/allocator_baseline_metadata.md).
- [ ] **Archives and release.** For changed packages, check `cargo package
  --list`, inspect normalized manifests and rehearse `cargo publish --dry-run`
  in dependency order on the declared graph. Confirm both explicit and pending
  publish routes in the [workflow](.github/workflows/rust-release.yml) before a
  version bump merges, because a main-branch bump can trigger publication.
  Retain version, tag/commit, crate checksum and registry/feature resolution
  from a fresh consumer with no local path override or mixed sources for
  exchanged types. Repeat from the declared Git source for Git consumers.

### Atlas consumer handoffs

Record each consumer commit, lock, target, selected Mnemosyne package/source
and feature set alongside the measured result. Start from the
[Atlas dependency inventory and F01/F03 contracts](docs/atlas-v1-handoffs.md).

| Consumer | Release acceptance |
| --- | --- |
| Moirai | Task spawn/run/cancel/drain exercises runtime allocation and direct core wherever enabled. Verify alignment, bounded retention and reclamation after drain. |
| Apollo | Repeated transforms exercise Eunomia scratch reuse, then explicit release. Record output agreement, warmed allocation count and retained bytes. |
| Coeus | Tensor buffers and staging use the declared host/device path. Verify disjoint ownership, alignment and rollback under failure. Route device completion qualification through the active Atlas/Hephaestus owner. |
| Kwavers | Registry facade and direct core/arena/heap/backend edges resolve coherently. Run the actual pooled buffer workload with allocation/release accounting. |
| RITK | Run the registry-backed pool workload and, where supported, the wasm linked-artifact path. Verify required imports and aligned ownership through normal execution. |
| Other inventory edges | Check each activated integration for Helios, Gaia, Hermes, Leto and other listed consumers at the changed boundary. Retain direct- and optional-dependency feature/source receipts. |

## MN-EUNOMIA-010-COHORT [major] — current slice

- [x] Inspect current main, open owner PRs and reserved ADR numbers; isolate work.
- [x] Record the datatype/public pool boundary and align the affected versions.
- [x] Reproduce the native counting-test failure on unchanged main; preserve
      its payload/assertions and pass the focused atomic-coordination regression.
- [x] Pass all 481 default native cases with zero skips and the original deadline.
- [x] Pass strict all-target/all-feature Clippy and warning-denied docs;
      26 doctests pass with one existing ignore.
- [x] Verify all six standard package archives and locked-source API release
      classification; minor boundaries do not claim backward compatibility.
- [x] Repair native optional-guard geometry; preserve the original telemetry and
      mapping/release assertions. Default 481, individual guards149 each, and
      all-feature arena 151 pass, zero skips. Windows/Linux cross checks pass.
- [x] Obtain authorization for the existing required Miri CI without changing gates.
- [x] Collect all exact-head required CI results at f36febc8: Miri, Loom,
      ThreadSanitizer, native verification and CI aggregate all pass.
- [x] Select Eunomia 0.10.0 published source a231e54d with verified registry receipts.
- [x] Merge PR #237 normally as b7e0e1e with an identical reviewed source tree;
      publisher 38752721843 succeeds. All six registry archive checksums and VCS
      source identities are independently verified, not yanked (ADR 0013).

## MN-NATIVE-GUARD-GEOMETRY [patch]

- [x] Check current owner file/hunk metadata without reading held implementation.
- [x] Reproduce the exact failing combined-feature case on unchanged main.
- [x] Record real OS page size and tail/header/both confirmed-call/byte matrix.
- [x] Preserve the original telemetry/mapping/release assertions and native deadline.
- [x] Repair only optional native guard geometry outside held registry hunks;
      validate real 16-KiB outcomes, metadata exclusion and full slack decommit.
- [x] Collect final Linux guard matrix, required Miri/Loom/TSan/CI and blocking
      API/package acceptance before publication. Windows runtime is unverified;
      cross compilation does not establish native execution.


## MN-WASM-ENV-2026-09-11 (owner: codex)

- [x] Gate the environment reader away from host-only `getenv` on wasm32.
- [x] Run native and wasm32 strict checks for `mnemosyne-local`.
- [x] Rebuild RITK's `ritk-snap` cdylib for wasm32 and record the result.
- [x] Run the focused native allocator tests, then close the item with the
      upstream and consumer commit references.

## MN-SCRATCH-RELEASE-2026-09-03 (owner: unclaimed)

- [ ] Measure Apollo's long-lived worker scratch retention and confirm the
      second pass remains allocation-free.
- [ ] Select the consumer-controlled reclamation trigger without adding work
      to the `with_scratch` steady-state path.
- [ ] Verify release behavior with a paired retention/allocation probe.

## MN-436 (owner: codex)

- [x] Reproduce and localize the exposed-provenance warnings through the Leto
      single-write storage path.
- [x] Preserve backend-allocation provenance in segment/page recovery and
      remove integer-to-pointer reconstruction.
- [x] Add boundary/value tests for aligned recovery and allocator-owned drops.
- [x] Run focused strict Miri, nextest, Clippy, docs, and SemVer gates.
- [x] Replace the hosted Miri test's `&mut` page projection with the
      mapping-provenance-preserving raw projection.
- [ ] Collect the hosted full-suite Miri result, then close the lease and board
      item with the merged source commit.

## Blocked — packed tagged pool state (owner: codex)

- [x] Preserve the packed layout assertions and synchronize `take_all`
      documentation.
- [ ] Compare warm-pool, handoff, eviction, and retention Criterion rows on a
      coherent native Windows toolchain; re-open when that environment exists.
