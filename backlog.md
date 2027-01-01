# Backlog

## Copy-on-write [minor] — #498

Keep uniqueness and release ordering inside Shared. Check Coeus storage
detachment and its metadata traffic with an independent host allocator.

## Fixed regions [arch]

- [arch] #474 implements [ADR 0016](docs/adr/0016-fixed-regions.md).

## Memory 0.18.0-alpha.5 [arch]

- [arch] #471 implements [ADR 0015](docs/adr/0015-scratch-ownership.md).
  Verify the staged graph and published identities before moving Moirai,
  Apollo, Leto, Hephaestus and Helios onto bound scratch.

## Memory 0.18.0-alpha.4 [minor] — initialized storage

RegionSlice owns a fixed initialized region. It drops only the initialized prefix
on failure and retains the original allocation through remote release. Verify
Horae #198 and Harmonia #159 against the packaged provider before rollout.

## Memory 0.18.0-alpha.3 [minor]

- [x] [minor] #480 Share alignment and release logic across byte and typed regions.
- [ ] [minor] Replace Apollo's direct allocation and padding in #857 after upstream publication.

## Arena 0.15.0-alpha.2

- [patch] Confirm the published bytemuck example after #477 lands.
- [patch] Verify allocation-free zero-sized scratch in the published archive.
- [patch] #460 and #461 restore bounded scratch retention and complex element support under combined features. Await hosted checks and package verification.
- [patch] Keep cache reuse across size buckets (#462, #465) separate from the region migration.

[Atlas v1 dependency backlog and release checklist](docs/atlas-v1-handoffs.md)

## Core 0.9.3 [patch]

- [patch] #482 verify Core alone against the artifact guard and confirm
  the hosted crates retain their published manifests.

- [patch] Verify standalone Core on aarch64-unknown-none from the public
  registry after release. Keep [#474](https://github.com/ryancinsight/Mnemosyne/issues/474)
  open for alloc-only region ownership and Moirai integration.

<a id="mnemosyne-stable-qualification"></a>
## MNEMOSYNE-STABLE-QUALIFICATION — the version ladder

The version ladder, its exits and the 1.0 gates live in
[docs/roadmap-1.0.md](docs/roadmap-1.0.md). The sprint and per-crate tables that
planned from Memory 0.10.2 were retired on 2026-12-26; they stay in git history
(`git show 9c48444:backlog.md`).

## Memory 0.18.0-alpha.2 [minor]

- [minor] Verify the published Region owner before changing the Moirai
  pool and deque pins (#472, ryancinsight/Moirai#1059). Keep the original
  process allocator independent in downstream tests.

- [minor] Qualify shared endpoint ownership with Moirai #1041. The source
  trial passes. Keep #466 open for published consumer evidence and preserve
  the 0.17.1 and 0.18.0 exits in the [roadmap](docs/roadmap-1.0.md).

## Ready

<a id="MN-RESCUE-QUEUE"></a>
- [x] [correctness] **MN-RESCUE-QUEUE — port rescue PR #190 onto main in slices.** done 2026-12-26 (tests and docs; no release).
  Of #190's hunks, 84 are on main in equivalent form and 9 are obsolete: rustfmt-only hunks, and `tls/os_helpers.rs` and `tls/native.rs`, which main removed or rewrote. The build-util test split is ported, and the directive logic it tested is now a private `nightly_tls_directives(feature_enabled, rustc_is_nightly)` with three tests of its own. #190's public `nightly_tls_directives() -> Vec<..>` replacing `emit_nightly_tls_cfg` is rejected, since it breaks the published 0.2.1 API for a gain the private helper already gives. Its `rerun-if-env-changed=RUSTC` line stays out, as main dropped it on purpose. The per-hunk classification is in PR #421's description.

<a id="MN-RESCUE-REFS"></a>
- [ ] [correctness] **MN-RESCUE-REFS — dispose of rescue refs that have no open PR or item.**
  status: classified 2026-12-26, branch deletion pending the owner's approval.
  Every hunk unique to `rescue/mnemosyne-audit-round2-extension` and `rescue/mnemosyne-219-whole-block-frees` is obsolete: an older form of the registry, leaf-byte accounting that main's design replaced, and one rustfmt change. `rescue/mnemosyne-audit-20260928` is #190's head. `rescue/mnemosyne-book-closure` (#240) adds only a `gap_audit.md` note that the `page_reset` and `make_guard` seams lack an arena consumer. That file is an append-only history whose next entries record both consumers (`reset_segment_pool`, the `segment-tail-guards` feature), so the note is rejected. PR #250's benchmark budgets are on main (b8eff53).
  **Next step:** delete the four `rescue/*` branches; #190 and #240 stay reachable through their pull refs.

<a id="MN-RESCUE-PRS"></a>
- [x] [correctness] **MN-RESCUE-PRS — classify released PRs #216, #218, #219, #220, #222 and #223.** done 2026-12-26.
  The #220→#216 stack landed again on 2026-12-19 as 72edd9e, 728b516, a54e508, 4e2ec59 and a1b652b: 97 hunks are on main and 2 are a CI exclusion the stack itself removed. Main has regression tests for the registry, unmap and whole-block-free fixes. #223's path-length script and its paths file are not ported: they need a Windows MSVC host, and their fingerprints match only the builds ADR 0012 measured. ADR 0012 now cites them on PR #223's head.

<a id="MN-MIRI-STRESS-BOUND"></a>
- [x] [verification] **MN-MIRI-STRESS-BOUND — state the miss rate the Miri stress size supports.** done 2026-12-26 (tests and docs; no release).
  The doc of `STRESS_PAIRS_PER_WORKER` now states the bound: with the lock and the head tag removed from `TaggedSegmentStack` (`push_chain` and `pop_inner` take no lock; both CASes publish the untagged pointer), the stress test fails a conservation assertion on all `k = 299` seeds `0..=298` at 250 pairs (297 lose a segment, 2 drain one twice), so at `α = 0.05` the per-seed miss probability is below `1 - 0.05^(1/299) ≈ 0.010`. The constant stays at 250.

<a id="MN-SCRATCH-RELEASE-2026-09-03"></a>
### MN-SCRATCH-RELEASE-2026-09-03 — bound Apollo worker scratch retention — done 2026-12-26 (tests and docs; no release)
  - Measured with a paired probe on a long-lived worker thread (`crates/mnemosyne/tests/counting_allocator/scratch_retention.rs`), modelled on Apollo's thread-local pools borrowed at nested input/output depths: the second pass makes zero allocations and zero reallocations; `release` keeps each depth's largest request, returns exactly the growth headroom above it and allocates nothing; the pass after `release` is allocation-free again. Unbounded borrows are returned whole, and `reset` clears provisions.
  - The reclamation trigger is the consumer's: `with_scratch_bounded` records provisions at no cost to the warm path, and `release`/`reset` run at quiescent points. Apollo (apollo-fft 0.34.1) calls `release` from a Moirai worker-idle hook.
  - Apollo-side follow-ups, outside this repository: apollo-fft 0.34.1's idle hook releases its kernel and plan pools but not the four transport pools in `infrastructure/transport/transform/storage.rs`, and it still requires `mnemosyne-memory ^0.11`.

## Blocked

<a id="atlas-mnemosyne-stage-d1"></a>
- [ ] [minor] **ATLAS-MNEMOSYNE-STAGE-D1 — branded device buffers.**
  status=blocked; milestone: M-policies-backends; owner=external integration; last-update=2026-09-04.
  Blocker: the Mnemosyne `MemoryBackend`, Melinoe lifetime brands, and
  Hephaestus device/stream completion contract do not yet share a branded
  asynchronous ownership boundary. Re-open when that provider seam and a
  concrete Coeus consumer target exist; no downstream adapter.
<a id="mnem-provider-publish-1"></a>
- [ ] [patch] **MNEM-PROVIDER-PUBLISH-1 — publish provider crates.**
  status=blocked; milestone: M-core-allocation; owner=external; last-update=2026-09-04. Re-open when
  crates.io contains the required Eunomia and Melinoe versions and Themis has
  a released source-aligned dependency graph.
<a id="mnem-tagged-pool-pack-1"></a>
- [ ] [perf-experiment] **MNEM-TAGGED-POOL-PACK-1 — compare packed pool state.**
  status=blocked; milestone: M-core-allocation; owner=codex; last-update=2026-09-04. Re-open on a coherent
  native Windows toolchain and a quiet Criterion run; compare warm-pool,
  handoff, eviction, and retention rows before changing cache-line layout.
<a id="ar-4"></a>
- [ ] [patch] **AR-4 — strengthen benchmark gate statistics.**
  status=blocked; milestone: M-core-allocation; owner=codex; last-update=2026-09-04. Re-open on a quiet
  machine for the paired sampling change and threshold baseline refresh.

<a id="MN-LOCAL-MIRI-UB"></a>
### MN-LOCAL-MIRI-UB — run the facade under Stacked Borrows and let `counting_allocator` wrap `Mnemosyne` under Miri — blocked
  priority: correctness; milestone: M-core-allocation; needs: none; scope: `crates/mnemosyne/tests/global_alloc_tests/`, `crates/mnemosyne/tests/counting_allocator.rs`, `.github/workflows/ci.yml`.
  **Blocker:** rust-lang/miri#2686, "Refresh provenance of global allocator" (`gh issue view 2686 -R rust-lang/miri --json title,state` prints state OPEN at the basis). Under Stacked Borrows the facade's `dealloc` and in-place `realloc`
  receive std's narrowed pointers and write past them (ADR 0012, Miri fact 3), so facade Stacked Borrows coverage stays zero. **Re-open trigger:** the same command prints state CLOSED.
  **Outcome:** `global_alloc_tests` passes Miri under Stacked Borrows with `leak::` included (only `policy::test_cuda_backends` stays out), and `counting_allocator` wraps `Mnemosyne` under Miri, dropping its `cfg(miri)` `System` inner (`counting_allocator.rs:24,28,35`).
  **Acceptance:** `MIRIFLAGS=-Zmiri-disable-isolation cargo +nightly miri nextest run -p mnemosyne-memory --profile miri -E 'binary(global_alloc_tests) & not test(=policy::test_cuda_backends)'` passes and `cargo +nightly miri nextest list` with that filter names `leak::test_leak_detector_integration`;
  the CI `miri` job has that step (`git grep -nF "binary(global_alloc_tests) & not test(=policy::test_cuda_backends)'" -- .github/workflows/ci.yml` prints two lines: the Tree Borrows step and this one);
  `git grep -nE "cfg\((not\()?miri" -- crates/mnemosyne/tests/counting_allocator.rs` prints nothing (3 lines at the basis); the comments citing this ID (`ci.yml`, `counting_allocator.rs:8-13`) are rewritten: `git grep -n "MN-LOCAL-MIRI-UB" -- crates .github` prints nothing.
  **Next step:** none until the blocker clears; then add the step and run the acceptance command.
  basis: origin/main 9dc65dd0263f00bc8fb7ee7dcfde2d06e51feb78.
