# Backlog

[Atlas v1 dependency backlog and release checklist](docs/atlas-v1-handoffs.md)

<a id="mnemosyne-stable-qualification"></a>
## MNEMOSYNE-STABLE-QUALIFICATION — mnemosyne stable-release qualification [patch] — todo

- Priority: correctness and verification. Milestones: [M-core-allocation, M-policies-backends and M-1.0](backlog/milestones.md), per [ADR 0014](docs/adr/0014-release-scope-1-0.md).
- Review basis: [default `b7efed9`](https://github.com/ryancinsight/Mnemosyne/tree/b7efed9ccb1d0046354fbe688c9cccf85f592ca2). The registry baseline for Memory 0.10.2 and Arena 0.7.2 is [published source `b81d685`](https://github.com/ryancinsight/Mnemosyne/releases/tag/crate-mnemosyne-memory-v0.10.2). The [Atlas handoff](docs/atlas-v1-handoffs.md) records the separate audited pin `789168ac`. Use all three references when comparing candidate source, published packages and Atlas integration.
- Next slice: qualify the 0.10.2/0.7.2 archives, compare each remaining rescue hunk against default and the affected released package, and pick the first reproduced caller defect. Record its intended package and version before implementation. Coordinate the ownership of overlapping hunks with [#287](https://github.com/ryancinsight/Mnemosyne/pull/287), [#288](https://github.com/ryancinsight/Mnemosyne/pull/288) and [#291](https://github.com/ryancinsight/Mnemosyne/pull/291).
- Arena 0.7.3 candidate: correct scratch alignment for wide POD records and empty borrows, and reuse compatible allocations at owned conversion boundaries. The wide-record regression reproduces at `e84201ee`. Qualify the archived package and run the exact-version Eunomia consumer before promotion.

### Repository sprint backlog

Sprint versions are `mnemosyne-memory` targets. Components have their own version
sequences below. A patch sprint can qualify an existing artifact or ship a
compatible correction. Reserve a new patch only for a releasable change, including
a dependency-floor fix needed by fresh consumers. Move a breaking 0.x change
to the affected package's next minor, with an API diff and migration note. When
a candidate is dropped, retarget any dependent version floor to a real artifact
and record the next unused patch on that line. Finish each sprint with its
[release handoffs and evidence](docs/atlas-v1-handoffs.md).
Close known correctness defects before the milestone they affect. Patch slots
after a milestone carry follow-on hardening or defects discovered after it closes.

| Sprint | Work in dependency order | Exit |
| --- | --- | --- |
| **0.10.2** [baseline] | Recover the Memory and Arena publication receipts, check the normalized package graph and rerun the exact-version Eunomia scratch consumer. Classify [MNEM-PROVIDER-PUBLISH-1](#mnem-provider-publish-1) against the actual archives. | Published source SHA, checksum, non-yanked status, archive API baseline and fresh graph are recorded. Open work is assigned to the package that owns the defect. |
| **0.10.3** [patch, if needed] | Classify [MN-RESCUE-QUEUE](#MN-RESCUE-QUEUE), [MN-RESCUE-REFS](#MN-RESCUE-REFS) and [MN-RESCUE-PRS](#MN-RESCUE-PRS) hunk by hunk. Take reproduced, compatible layout, provenance or reclamation fixes first. Resolve the Loom test-graph and benchmark naming changes through #291 if accepted. | Each hunk has a regression, landed-source receipt or retirement rationale. A compatible fix passes the focused native and applicable safety tests and preserves the public API. |
| **0.11.0** [minor] | Close **M-core-allocation**. Specify valid layout, zero-size handling by API, allocation failure, alignment, ownership and realloc rollback across core, arena, local, explicit/branded heap and the facade. Plan a compatible allocator cohort across decay and the C shim so pool owners resolve together. Resolve [MN-LOCAL-MIRI-TREE](#MN-LOCAL-MIRI-TREE) and [MN-PROF-MIRI-FRAMES](#MN-PROF-MIRI-FRAMES) on the real facade and classify [MN-LOCAL-MIRI-UB](#MN-LOCAL-MIRI-UB) against current tooling. | Small/large/huge and over-aligned paths, remote frees and thread exit pass conservation and failure-oracle checks. The real Moirai task workload returns allocations to baseline after drain. |
| **0.11.1** [patch] | Harden scratch growth/reset/release, queued frees, decay and telemetry. Finish the [Apollo scratch item](#MN-SCRATCH-RELEASE-2026-09-03) and profiler accounting across TLS teardown. | Scratch warm reuse allocates zero additional bytes, explicit reclamation meets the documented provision, and before/after ownership and profiler accounting agree. |
| **0.11.2** [patch] | Stabilize the 0.11 consumer closure. Qualify one resolved or public type identity per scenario, including registry-normalized Themis/Melinoe and the Eunomia 0.10/0.11/0.12 boundary. Verify build helpers and the build-util release route, plus C-shim dependency fixes where needed. | Fresh registry facade and direct-component consumers pass. Replay Apollo, Coeus, Moirai, Kwavers and RITK paths on the locked closure. Route any public type break to the component minor sprint. |
| **0.12.0** [minor] | Close **M-policies-backends**. Review policy, backend, TLS, guard, placement, profiling, decay and C ABI contracts. Assign an owner and support level per platform/feature. Approve migration for any API break, including a possible build-util TLS helper change. | A common allocation trace checks alignment, failure, reclamation and peak live bytes under each supported policy/backend. Publish a capability matrix and the proposed per-crate stable surface. |
| **0.12.1** [patch] | Correct native guard-page geometry, placement/fallback, profiling/decay accounting and hardening behavior if qualification finds regressions. Resolve [MN-CI-WASM-CHECK](#MN-CI-WASM-CHECK) and record a real wasm link probe. | Native Linux, Windows and macOS evidence covers the declared support matrix and real page sizes. WASM compile/link evidence is labeled separately from runtime evidence. Device claims have real runs or an explicit unsupported/preview disposition. |
| **0.12.2** [patch] | Rehearse release packaging, TLS helper and C ABI consumers. Finish quiet-host performance and retained-memory comparisons. Qualify direct Atlas package consumers and the facade's full optional/default dependency closure. | Packaged consumers resolve cleanly, C callers validate ABI behavior, toolchains match declarations, and selected Criterion rows pass with complete, repeatable data. |
| **1.0.0-beta.1** [major prerelease] | Freeze supported Rust API, C ABI where retained, features, MSRV, tier matrix, unsafe contracts, ownership/rollback behavior and migration notes. Confirm independent release or pre-1.0 disposition for each publishable component. | API/ABI inventory, exception owners and compatibility decisions are reviewed. Prerelease packages use an explicit prerelease dependency graph where needed. |
| **1.0.0-rc.1** [major prerelease] | Rehearse the provider-first publish graph and rerun native, applicable safety, benchmark and Atlas consumer exits against exact candidate artifacts on a clean checkout. Increment RC on a code or contract change. | Unskipped required gates, independent review and all applicable Atlas evidence are attached to the candidate. Review any version-only tree delta required for stable packaging. |
| **1.0.0** [major] | Close **M-1.0** under ADR 0014, publish approved components upstream first and then Memory, and verify receipts in fresh consumers. Offer the release artifacts and lock evidence to Atlas consumers before their pin updates. | Stable registry archives, source tags, resolved feature graphs, installation, execution and release notes agree. |
| **1.0.1** [maintenance, conditional] | Triage stable installation, allocation and ABI regressions with the exact 1.0.0 artifact. Release a compatible patch only for a confirmed change. | The original regression and an unchanged 1.0.0 consumer pass on the patched graph. Follow-on breaking work needs a major version. |

### Per-crate version targets

The versions below are candidates tied to the sprint scopes above, in release
order where packages share a sprint. Publish each changed package only after its
declared dependency path is available. The proposed 1.0.0 dispositions require
review at beta, including packages used as implementation dependencies. A
pre-1.0 exception must name the owner, compatibility commitment and next exit.

| Package | Reviewed version | Planned patch and minor candidates | Proposed 1.0 disposition and owner scope |
| --- | --- | --- | --- |
| `mnemosyne-memory-core` | 0.3.0 | 0.3.1 in 0.10.3 → 0.4.0 in 0.12.0 | 1.0.0 candidate for layout, size classes, unsafe primitives and sealed policy contracts. Inventory public representation commitments. |
| `mnemosyne-build-util` | 0.2.1 | 0.2.2 in 0.11.2 → 0.3.0 in 0.12.0 if the ADR approves a breaking API → 0.3.1 in 0.12.2 | 1.0.0 candidate for the build-script directive contract. Exercise stable and nightly callers of the TLS probe and keep a compatibility entry point where viable. |
| `mnemosyne-backend` | 0.6.0 | 0.6.1 in 0.10.3 → 0.7.0 in 0.12.0 → 0.7.1 in 0.12.1 | 1.0.0 candidate for host mapping, alignment, reset, guard and capability reporting. Verify CUDA support independently on hardware before declaring it stable. |
| `mnemosyne-prof` | 0.2.1 | 0.2.2 in 0.11.0 → 0.2.3 in 0.11.1 → 0.3.0 in 0.12.0 → 0.3.1 in 0.12.1 | 1.0.0 candidate for sampled allocation/leak reporting, recursion and TLS teardown. Establish bounded overhead and frame provenance. |
| `mnemosyne-hardened` | 0.2.1 | 0.2.2 in 0.11.2 → 0.3.0 in 0.12.0 → 0.3.1 in 0.12.1 | 1.0.0 candidate for the published policy surface. Compare its guarantees and type identities with the core/facade policies before freezing its API. |
| `mnemosyne-arena` | 0.7.2 | 0.7.3 in 0.10.3 → 0.8.0 in 0.11.0 → 0.8.1 in 0.11.1 → 0.8.2 in 0.11.2 → 0.9.0 in 0.12.0 → 0.9.1 in 0.12.1 | 1.0.0 candidate for segment ownership, orphan/huge pools, scratch capacity and typed buffer behavior, including direct Atlas consumers. |
| `mnemosyne-decay` | 0.3.3 | 0.4.0 in 0.11.0 → 0.4.1 in 0.11.1 → 0.5.0 in 0.12.0 → 0.5.1 in 0.12.1 | 1.0.0 candidate for reset/decommit timing, accounting and eventual reclaim, including outstanding-memory safety. |
| `mnemosyne-local` | 0.7.0 | 0.7.1 in 0.10.3 → 0.8.0 in 0.11.0 → 0.8.1 in 0.11.1 → 0.8.2 in 0.11.2 → 0.9.0 in 0.12.0 → 0.9.1 in 0.12.1 | 1.0.0 candidate for TLS lifecycle, local and remote free, reentrancy and handoff under contention. |
| `mnemosyne-heap` | 0.7.0 | 0.7.1 in 0.10.3 → 0.8.0 in 0.11.0 → 0.8.1 in 0.11.1 → 0.9.0 in 0.12.0 → 0.9.1 in 0.12.2 | 1.0.0 candidate for explicit, branded and tiered heap ownership, orphan/drop cleanup and realloc rollback. |
| `mnemosyne-c-shim` | 0.3.3 | 0.4.0 in 0.11.0 → 0.4.1 in 0.11.2 → 0.5.0 in 0.12.0 → 0.5.1 in 0.12.2 | 1.0.0 candidate for documented C symbols, layout/errno semantics and supported interposition modes. Gate per C runtime and platform. |
| `mnemosyne-memory` (Rust `mnemosyne`) | 0.10.2 | 0.10.3 → 0.11.0 → 0.11.1 → 0.11.2 → 0.12.0 → 0.12.1 → 0.12.2 | Required 1.0.0 facade. Own global allocation, warmup, options, public re-exports and the installed consumer contract. |
| `mnemosyne-benchmarks` | 0.2.0 | 0.10.3 row collection → 0.11.1 allocator/scratch baselines → 0.12.2 release comparisons | Private harness on the repository train. Own selected row completeness, repeatability, comparator linkage and memory reports. |
| `mnemosyne-fuzz` | 0.0.0 | 0.11.0 allocation/layout corpus → 0.12.2 C ABI and regression replay | Private workspace on the repository train. Own frozen corpus, exact lockfile and repeatable campaign results. |
| Loom models (in core/arena on reviewed main) | Embedded | 0.10.3 review [#291](https://github.com/ryancinsight/Mnemosyne/pull/291) → 0.11.0 run model exits | Private verification. If #291 lands, track `mnemosyne-loom-models` at 0.0.0 with its independent lock and preserved coverage. |

Keep the feature-aware normal/build graph topological. Start with core and
build-util, then backend/prof/hardened, arena, decay, local, and heap/C shim.
Memory follows its required closure, including the optional heap edge activated
by default. The other packages can release as their own providers become
available. Move an ownership or type-identity change as a cohort when older
compatible requirements would otherwise combine distinct allocator state or
public types. Test the prior supported consumer graph and the candidate graph.
Verify the actual graph from normalized archives because published dependencies
can differ from workspace Git/path resolution. Match the Melinoe
brand and Themis topology types across any public seam. Keep RITK's wasm
link test and native device evidence scoped to the support matrix.

**Release blockers.** Known allocator correctness defects and unexplained required
safety failures block promotion. Track the upstream Stacked Borrows limit in
[MN-LOCAL-MIRI-UB](#MN-LOCAL-MIRI-UB) and distinguish any proved tooling limit
from allocator behavior through reviewed, independently applicable coverage.
Keep packed pool state and asynchronous branded device work in their existing
blocked items until the corresponding hardware or provider seam exists. Resolve
any interaction between their missing evidence and the declared Atlas exit
before freezing scope. Classify a quiet-host benchmark failure before changing
thresholds or publishing. The [explicit release SemVer allowlist](.github/workflows/rust-release.yml)
omits `mnemosyne-build-util` at the review basis. Prove its SemVer and publishing
route before its first candidate bump in 0.11.2 and repeat the check in 0.12.2.

## Ready

<a id="MN-RESCUE-QUEUE"></a>
- [ ] [correctness] **MN-RESCUE-QUEUE — port rescue PR #190 onto main in slices.**
  priority: correctness; milestone: M-core-allocation; status: todo; needs: none; scope: the work at
  `refs/pull/190/head` (released 2026-11-10).
  **Outcome:** each #190 hunk is ported or proven obsolete; then delete `rescue/mnemosyne-audit-20260928`.
  **Acceptance:** after `git fetch origin pull/190/head`, each path of `git diff --name-status
  FETCH_HEAD~1 FETCH_HEAD` is ported to main or rejected with its reason in the closing PR.
  **Next step:** one slice per PR, at most 400 changed lines; move main's files, never copy #190's older bodies.
  Unported: build-util tests split
  with `emit_nightly_tls_cfg()` -> `nightly_tls_directives() -> Vec<&'static str>` and its three `build.rs` callers (public
  break of published `mnemosyne-build-util` 0.2.1: [major] ADR first). Root `checklist.md` is retired with its open entries folded into `MN-SCRATCH-RELEASE-2026-09-03`, `MN-436-CLOSEOUT`, and existing `MNEM-TAGGED-POOL-PACK-1`.
  Obsolete, reject with this reason: #190's rustfmt-only hunks, already on main or in files main removed or rewrote (`tls/os_helpers.rs`, `tls/native.rs`).
  basis: origin/main d9ddf96d.

<a id="MN-RESCUE-REFS"></a>
- [ ] [correctness] **MN-RESCUE-REFS — dispose of rescue refs that have no open PR or item.**
  priority: correctness; milestone: M-core-allocation; status: todo; needs: none; scope: the refs below.
  **Outcome:** each ref is ported to main, shown landed (`git merge-tree --write-tree origin/main <head>` prints main's tree),
  or released with its branch deleted.
  **Acceptance:** none of `rescue/mnemosyne-audit-round2-extension`, `rescue/mnemosyne-219-whole-block-frees` and
  `rescue/mnemosyne-book-closure` remains on origin, and main or a pull ref reaches each; PR #240 is ported
  or rejected with a reason (PR #250's benchmark budgets are ported).
  **Next step:** diff each against main: `rescue/mnemosyne-audit-round2-extension` (sibling commit of #190 on the same parent;
  3 files differ from it), `rescue/mnemosyne-219-whole-block-frees` (28 files, +728/-121 since its merge-base with main),
  `rescue/mnemosyne-book-closure` (#240).
  basis: origin/main d8480efd.

<a id="MN-RESCUE-PRS"></a>
- [ ] [correctness] **MN-RESCUE-PRS — classify released PRs #216, #218, #219, #220, #222 and #223.**
  priority: correctness; milestone: M-core-allocation; status: todo; needs: none; scope: `refs/pull/<N>/head` of each listed PR.
  **Outcome:** each pull ref is shown landed on main, ported, or rejected with a reason; no released PR lacks a citing item.
  **Acceptance:** for each head, `git merge-tree --write-tree origin/main <head>` prints main's tree, or the closing PR cites its port or rejection.
  **Next step:** compare `rescue/mnemosyne-219-whole-block-frees` with #218 and #219 (it holds a commit titled like #219 whose head is not its ancestor), then the rest.
  basis: origin/main 75ee517b.

<a id="MN-LOCAL-MIRI-TREE"></a>
### MN-LOCAL-MIRI-TREE — make `global_alloc_tests` Tree-Borrows-clean and run it in the CI Miri job — todo
  priority: correctness; milestone: M-core-allocation; needs: none; scope: `crates/mnemosyne-local/src/free/classified.rs`,
  `crates/mnemosyne-local/src/local_alloc/page/allocation.rs`, `crates/mnemosyne/tests/global_alloc_tests/`, `.github/workflows/ci.yml`.
  **Outcome:** any program that allocates through `Mnemosyne` is Miri-clean under Tree Borrows. At the basis Tree Borrows rejects the page-metadata read at `free/classified.rs:101` and the `alloc_count` update at `local_alloc/page/allocation.rs:57`,
  and `ci.yml:498-522` runs only `counting_allocator` from the facade. ADR 0012 accepts the registry through which `locate_segment` reaches page metadata; its code is at `refs/pull/220`, `/218`, `/219`, `/222` and the CI step at `/216`, the same refs MN-RESCUE-PRS classifies.
  **Reproduce:** `MIRIFLAGS="-Zmiri-disable-isolation -Zmiri-tree-borrows" cargo +nightly miri test -p mnemosyne-memory --test global_alloc_tests -- basic::test_basic_allocation`.
  **Acceptance:** with the `MIRIFLAGS` above, `cargo +nightly miri nextest run -p mnemosyne-memory --profile miri -E 'binary(global_alloc_tests) & not test(/^leak::/) & not test(=policy::test_cuda_backends)'` passes at the default seed and `-Zmiri-seed=1` to `4` (ADR 0012, Miri fact 2),
  and a step of the CI `miri` job runs it: `git grep -nF "binary(global_alloc_tests) & not test(/^leak::/) & not test(=policy::test_cuda_backends)'" -- .github/workflows/ci.yml` prints one line (nothing at the basis).
  Only those two exclusions are admitted: `leak::` until MN-PROF-MIRI-FRAMES, and `policy::test_cuda_backends`, which reaches `dlopen` (`crates/mnemosyne-backend/src/backends/cuda/loader.rs:88`) through `is_cuda_available` (`policy.rs:80`);
  that Miri lacks `dlopen` on Linux is the claim of the step comment at `refs/pull/216/head`, not reproduced here. `cargo +nightly miri nextest list -p mnemosyne-memory -E 'binary(global_alloc_tests)'` (same `MIRIFLAGS`) names every test that `cargo nextest list -p mnemosyne-memory -E 'binary(global_alloc_tests)'` names at the basis (list recorded in the closing PR),
  and `git grep -nE "cfg(_attr)?[!(].*miri|#\[ignore" -- crates/mnemosyne/tests/global_alloc_tests crates/mnemosyne/tests/global_alloc_tests.rs crates/mnemosyne-local/src/free/classified.rs crates/mnemosyne-local/src/local_alloc/page/allocation.rs` prints nothing (nothing at the basis), so neither a test nor the scoped free path leaves the run through a Miri gate.
  `git grep -n "stay out until MN-LOCAL-MIRI-UB" -- .github/workflows/ci.yml` prints nothing (`ci.yml:502` at the basis): the `ci.yml:498-507` comment no longer keeps the facade's other tests out.
  **Next step:** port the registry slices in the ADR's order, one PR each of at most 400 changed lines, then the CI step.
  basis: origin/main 9dc65dd0263f00bc8fb7ee7dcfde2d06e51feb78.

<a id="MN-PROF-MIRI-FRAMES"></a>
- [ ] [correctness] **MN-PROF-MIRI-FRAMES — keep captured frame provenance in `mnemosyne-prof`.**
  priority: correctness; milestone: M-core-allocation; status: todo; needs: MN-LOCAL-MIRI-TREE; scope:
  `crates/mnemosyne-prof/src/sampler/`, `.github/workflows/ci.yml`.
  **Outcome:** the sampler stores captured frames as pointers rather than `usize`, so `backtrace::resolve` receives the provenance `frame.ip()` carried.
  Once MN-LOCAL-MIRI-TREE lets `global_alloc_tests` run under Miri, `leak::test_leak_detector_integration` reaches Undefined Behavior under Tree Borrows (carried from the earlier item, not re-run; its Stacked Borrows run belongs to MN-LOCAL-MIRI-UB)
  in `backtrace`'s `miri_resolve_frame`, called from `sampler/report.rs:133` with an address that has no provenance.
  **Acceptance:** with `MIRIFLAGS="-Zmiri-disable-isolation -Zmiri-tree-borrows"`, `cargo +nightly miri nextest run -p mnemosyne-memory --profile miri -E 'binary(global_alloc_tests) & not test(=policy::test_cuda_backends)'` passes, so `leak::` runs
  (MN-LOCAL-MIRI-TREE's `policy::test_cuda_backends` exclusion stays), and `cargo +nightly miri nextest list -p mnemosyne-memory -E 'binary(global_alloc_tests)'` names `leak::test_leak_detector_integration`.
  The `miri` job's Tree Borrows step runs that filter: `git grep -nF "binary(global_alloc_tests) & not test(=policy::test_cuda_backends)'" -- .github/workflows/ci.yml` prints one line (nothing at the basis) and `git grep -n "leak::" -- .github/workflows/ci.yml` prints nothing.
  MN-LOCAL-MIRI-TREE's `cfg`/`ignore` grep still prints nothing. That run also guards the sampler's TLS copy-out fix, which only `leak::` reaches under Miri.
  **Next step:** replace the interner's `[usize]` frame type with a pointer newtype, keeping its hash and the shard selection unchanged.

<a id="MN-LOOM-STACK-MODEL"></a>
- [ ] [verification] **MN-LOOM-STACK-MODEL — state in the loom model's doc that it over-approximates the locked stack.**
  priority: verification; milestone: M-core-allocation; status: todo; needs: none; scope:
  `verification/loom/tests/loom_tagged_stack.rs`, `crates/mnemosyne-arena/src/segment/pool/tagged_stack/tests.rs`.
  **Outcome:** the module doc says what the model is. Every shipped mutator holds `mutation_lock`
  (`tagged_stack.rs:144,162,178,233`), so no two overlap; the model's `pop` and both tests
  (`a_popped_node_carries_the_link_its_pusher_published`, `concurrent_pops_never_hand_out_the_same_node`) run unlocked
  threads, a sound over-approximation of the locked stack (a lock-faithful model would serialize the mutators and have nothing to explore).
  The doc calls pop "the lock-free part" (`loom_tagged_stack.rs:10`), which reads as a claim about the shipped stack.
  **Acceptance:** the module doc states that every shipped mutator holds `mutation_lock`, that the model drops the lock on purpose,
  and that a pass therefore covers the locked stack; `len` (`tagged_stack.rs:53`) is named as the one unlocked reader;
  `cargo test --locked --manifest-path verification/loom/Cargo.toml --release --test loom_tagged_stack` passes; `tagged_stack/tests.rs:178-179` stays true.
  **Next step:** reword the module doc; no model change.
  basis: origin/main 315eab70b0c863abb1c6e1d36bafa1768bdd6783.

<a id="MN-MIRI-STRESS-BOUND"></a>
- [ ] [verification] **MN-MIRI-STRESS-BOUND — state the miss rate the Miri stress size supports.**
  priority: verification; milestone: M-core-allocation; status: todo; needs: none; scope:
  `crates/mnemosyne-arena/src/segment/pool/tagged_stack/tests.rs`.
  **Outcome:** the doc of `STRESS_PAIRS_PER_WORKER` (`tests.rs:160-180`) gives a one-sided upper bound on the probability that one Miri seed misses a stack with the lock and the head tag removed,
  from a stated seed count and confidence, in place of "250 sits 2.5x above the point where detection saturates". It records 12 of 12 seeds detecting at 250 pairs and names the seeds.
  With zero misses in `k` independent seeds the per-seed miss probability is below `1 - α^(1/k)` at confidence `1 - α` (`k = 12`, `α = 0.05` gives 0.22; `k = 299` gives 0.01).
  **Acceptance:** the doc states `k`, `α`, the seeds and the bound; a Miri run of the same mutant over those seeds fails the conservation assertion (`tests.rs:224-227`) on every one, recorded in the closing PR; the constant changes only if the stated bound is unacceptable for a stated reason.
  **Next step:** choose `k` and `α`, then run the mutant over that many `-Zmiri-seed` values.
  basis: origin/main 7f2d1b55130119790953a773b59a854b4f18c936.

<a id="MN-CI-DRAFT-READY"></a>
### MN-CI-DRAFT-READY — skip heavy CI jobs on draft PRs and run CI when a PR becomes ready — todo
  priority: verification; milestone: M-core-allocation; needs: none; scope: `.github/workflows/ci.yml`, `.github/workflows/msrv.yml`.
  **Outcome:** a draft PR whose head has `code=true` in `ci.yml`'s classifier (a path matching `crates/*`, `fuzz/*`, `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `deny.toml`, `scripts/*` or `.github/workflows/*`, `ci.yml:73`) runs no heavy job and fails `CI aggregate`; marking it ready starts the full run.
  At the basis `ci.yml:4` and `msrv.yml:12` list no `types`, so `ready_for_review` starts no run, and no job of either file tests `pull_request.draft`. A `code=true` draft head runs `verify`, `supply-chain`, `loom`, `miri`, `test-aarch64`, `benchmark-hygiene` and `test-tsan` (`ci.yml:115,205,230,295,527,576,601`);
  `lockfile` and `semver` also run when `manifest` is `'true'` (`ci.yml:92,104`), which `ci.yml:78` sets only for `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `deny.toml` and `.github/workflows/*`. `msrv.yml`'s `check` runs on a draft touching its `paths` (`msrv.yml:13-18`: `.github/workflows/msrv.yml`, `Cargo.lock`, `Cargo.toml`, `crates/**`, `rust-toolchain.toml`),
  not one touching only `scripts/*` or `ci.yml`; a head touching none of the `ci.yml` paths skips the nine jobs behind `changes` through the classifier (`changes` and `aggregate` still run). `adr-index.yml:32` carries the gate; `msrv.yml` is in scope.
  **Acceptance:** `python -c "import yaml;[print(f,(yaml.safe_load(open(f))[True]['pull_request'] or {}).get('types'),[j for j,v in yaml.safe_load(open(f))['jobs'].items() if j not in ('changes','aggregate') and 'draft == false' not in str(v.get('if'))]) for f in ('.github/workflows/ci.yml','.github/workflows/msrv.yml')]"`
  prints the four types `opened`, `synchronize`, `reopened`, `ready_for_review` and `[]` for both files (`None` and nine names, then `None` and `['check']`, at the basis); and `python -c "import yaml;print(any('pull_request.draft' in str(s.get('if')) and 'exit 1' in str(s.get('run')) for s in yaml.safe_load(open('.github/workflows/ci.yml'))['jobs']['aggregate']['steps']))"` prints `True` (`False` at the basis);
  on a draft PR touching `crates/**`, `verify`, `miri`, `loom` and `test-tsan` conclude `skipped` and `CI aggregate` fails, and marking it ready starts a run (event `pull_request`, action `ready_for_review`) in which they run; both run links in the closing PR.
  **Next step:** add the `types` list to both workflows, `github.event.pull_request.draft == false` (the form of `adr-index.yml:32`) to each job's `if:`, and a failing draft step to `aggregate`.
  basis: origin/main 9dc65dd0263f00bc8fb7ee7dcfde2d06e51feb78.

<a id="MN-HUGE-POOL-TEST-SEGMENT"></a>
### MN-HUGE-POOL-TEST-SEGMENT — build the test `Segment` once, with no integer-to-pointer cast — todo
  priority: verification; milestone: M-core-allocation; needs: none; scope: `crates/mnemosyne-arena/tests/huge_pool_concurrency.rs`,
  `crates/mnemosyne-arena/tests/segment_pool_concurrency.rs`, `crates/mnemosyne-arena/src/segment/tests_huge_pool.rs`, `gap_audit.md`.
  **Outcome:** one function boxes a zeroed `Segment` and calls `Segment::initialize` for these tests; three do at the basis: `tests_huge_pool.rs:53-66`
  (`core::ptr::without_provenance_mut(raw)`, `:58`), `huge_pool_concurrency.rs:24-37` and `segment_pool_concurrency.rs:19-29`, both with `raw as *mut u8` (`:30`, `:27`);
  the first also widens `block_size as usize` (`:84`). Its module doc says "The repo has no `loom` harness" (`huge_pool_concurrency.rs:10`), false since `tests/loom_tagged_stack.rs` and the CI `loom` job (`ci.yml:227`).
  **Acceptance** (P = `crates/mnemosyne-arena/tests crates/mnemosyne-arena/src/segment/tests_huge_pool.rs`): `git grep -cE "Segment::initialize[[:space:]]*\(" -- $P` prints one line, count 1 (three files at the basis);
  `git grep -nE " as " -- $P | grep -vE ":[0-9]+:[[:space:]]*//"` prints nothing (3 lines: the two `raw as *mut u8` and `block_size as usize`); `git grep -nE "no .loom. harness" -- crates` prints nothing (1 line);
  `git diff -U0 origin/main...HEAD -- crates | grep -E "^\+[[:space:]]*pub"` prints nothing; `cargo nextest list -p mnemosyne-arena` names both `*_concurrent_push_pop_conserves_every_segment` tests before and after.
  `git grep -l "Segment::initialize" -- crates/mnemosyne-arena` lists only `src/arena.rs`, `src/arena/tests.rs`, `src/segment/alloc/allocate.rs`, `src/segment/pool/tagged_stack/tests.rs`, `src/segment/tests.rs` and `src/segment/tests_huge_pool.rs` (8 files at the basis; no new builder file);
  `git diff -U0 origin/main...HEAD -- crates/mnemosyne-arena | grep -E "^\+[^+]" | grep -vE "^\+[[:space:]]*//" | grep -E " as "` prints nothing.
  **Next step:** fold both stress tests into in-crate leaves (they use only `GlobalHugePool` and `GlobalSegmentPool`) so the builder in `tests_huge_pool.rs` serves them; a `tests/common` module would keep two builders. `loom_tagged_stack.rs` stays; update the `gap_audit.md:7` link.
  basis: origin/main 9dc65dd0263f00bc8fb7ee7dcfde2d06e51feb78.

<a id="MN-PROCESS-TAG-CITES"></a>
### MN-PROCESS-TAG-CITES — drop comments that cite board items whose blocks are gone — todo
  priority: verification; milestone: M-core-allocation; needs: none; scope: the seven lines named below.
  **Outcome:** no comment names a deleted board ID, and each keeps its rationale. Sites at the basis: `crates/mnemosyne-arena/src/scratch/aligned_vec/length.rs:33`, `.../scratch/pool/borrow.rs:98` and `.../scratch/tests.rs:1126,1130` (MN-SCRATCH-GROWTH-COST),
  `.github/workflows/ci.yml:143` and `scripts/safety_ratchet.py:10` (MNEM-UNSAFE-DOC-1), `ci.yml:467` (MN-459).
  **Acceptance:** `git grep -nE "MN-459|MNEM-UNSAFE-DOC-1|MN-SCRATCH-GROWTH-COST" -- . ":!backlog.md"` prints nothing (7 lines at the basis); `git grep -c amortized -- crates/mnemosyne-arena/src/scratch/aligned_vec/length.rs crates/mnemosyne-arena/src/scratch/pool/borrow.rs crates/mnemosyne-arena/src/scratch/tests.rs`
  still prints counts of at least 3, 2 and 2; `git diff -U0 origin/main...HEAD -- crates .github | grep -E "^[+-]" | grep -vE "^(\+\+\+|---)" | grep -vE "^[+-][[:space:]]*(//|#)"` prints nothing, so only comment lines change; `git grep -cE "baseline lives|lowers .BASELINE. in the same change|own test helpers pass both borrow" -- .github/workflows/ci.yml scripts` still prints `ci.yml:2` and one `scripts/` file with count 1 (the rationale of `ci.yml:143`, `:467` and `safety_ratchet.py:10` stays).
  **Next step:** reword each comment to state its reason without the ID.
  basis: origin/main 9dc65dd0263f00bc8fb7ee7dcfde2d06e51feb78.

<a id="MN-CI-WASM-CHECK"></a>
### MN-CI-WASM-CHECK — compile the wasm32 backend in CI — todo
  priority: verification; milestone: M-core-allocation; needs: none; scope: `.github/workflows/ci.yml`, `docs/adr/0011-wasm-memory-backend.md`, and the crate the check names if it fails at the basis.
  **Outcome:** a CI job compiles `mnemosyne-backend` and `mnemosyne-local` for `wasm32-unknown-unknown`, so the wasm32 backend (`crates/mnemosyne-backend/src/backends/mod.rs:19-22`) and the environment-reader gate (`crates/mnemosyne-local/src/options.rs:3`) cannot regress unseen.
  At the basis `git grep -n wasm32 -- .github` prints nothing: no job builds any crate for that target. ADR 0011 (`:51`) records one `cargo check --target wasm32-unknown-unknown --offline`; its `Board item:` line (`:7`) links the removed block `backlog.md#mn-wasm-2026-09-06`.
  **Acceptance:** `cargo check --locked --target wasm32-unknown-unknown -p mnemosyne-backend -p mnemosyne-local` exits 0, and the same command on a tree without `backends/mod.rs:19-22` exits nonzero (`mapping.rs:19`, compiled unconditionally by `lib.rs:36`, imports `DefaultBackend` from `lib.rs:43`; both runs recorded in the closing PR);
  a `ci.yml` job runs it after `rustup target add wasm32-unknown-unknown` and is a `needs` entry of `aggregate` (`git grep -n "wasm32-unknown-unknown" -- .github/workflows/ci.yml` prints the install and the check; `ci.yml:650` lists the job);
  `git grep -n "backlog.md#mn-wasm" -- docs` prints nothing (`docs/adr/0011-wasm-memory-backend.md:7` at the basis) and ADR 0011's Verification section names the job.
  **Next step:** add the job gated on `code=true`; `cargo check` proves compilation, not link-safety (no host `getenv` import), which needs a linked artifact and is outside this item.
  basis: origin/main 9dc65dd0263f00bc8fb7ee7dcfde2d06e51feb78.

<a id="MN-WARM-THREAD-TEST"></a>
### MN-WARM-THREAD-TEST — assert the one allocation and one free `warm_current_thread` records — todo
  priority: verification; milestone: M-core-allocation; needs: none; scope: `crates/mnemosyne/src/allocator.rs`, `crates/mnemosyne/tests/`.
  **Outcome:** a test fails under each mutant below. `tests/counting_allocator.rs` calls `warm_current_thread` only to move initialization out of its window; with the `CountingAllocator` wrapping `Mnemosyne`, the call's own allocation bypasses the wrapper, so no assertion depends on it. The function performs one `Mnemosyne.alloc` and, for a non-null pointer, one `Mnemosyne.dealloc`; both land in the per-class counters, whose live estimate is allocations minus deallocations (`crates/mnemosyne-local/src/bin_stats/api.rs:39` is the live-estimate formula; `total_live_bytes` is at `:75-80`).
  **Acceptance:** `cargo nextest run -p mnemosyne-memory` passes unmutated and fails for each mutant, applied alone to `warm_current_thread`: M1 the `Mnemosyne.alloc(layout)` call replaced by a null pointer, M2 the `Mnemosyne.dealloc(ptr, layout)` call removed; the killing test is named in the closing PR. At present both mutants pass all 44 tests.
  **Next step:** on a fresh thread, `flush_tls_stats`, read `total_alloc_count` and `total_live_bytes`, call `warm_current_thread`, flush, and assert the allocation count rose and the live bytes did not: M1 leaves the allocation count unchanged (`total_alloc_count` sums `ALLOC_COUNT`, `api.rs:84-86`, and the null pointer skips the free; derived, unrun), M2 raises the live bytes by one 16-byte class-0 block (the 8-byte request maps to class 0 and `MIN_BLOCK_SIZE` is 16, `crates/mnemosyne-core/src/constants.rs:34`; derived, unrun). The counters are process-wide statics, so the test needs its own test binary or serialization against other allocating tests. Whether the call warms anything is not claimed; do not weaken the existing window tests.
  basis: origin/main b8a9fb20437d83effd10b63868d6aa04baeb728d.

<a id="MN-MODULE-ROOT-BODIES"></a>
### MN-MODULE-ROOT-BODIES — move the bodies of three module roots into leaf modules — todo
  priority: tightening; milestone: M-core-allocation; needs: none; scope: `crates/mnemosyne-arena/src/segment/pool.rs`, `crates/mnemosyne-backend/src/backends/cuda.rs`, `crates/mnemosyne-core/src/types/page.rs` and the leaves beside them.
  **Outcome:** each of the three module roots is a manifest (module tree, curated re-exports, docs), not an implementation. Each held its body as `mod.rs` before the flat-module rename and was counted as implementation-bearing; it is still a module root with a child directory, but the scan keys on `mod.rs` and no longer counts it (`gap_audit.md`, implementation-bearing row).
  **Acceptance:** `manifest_body_lines` of `scripts/atlas-conformance.py` (Atlas) returns at most 20 for each file (53, 63 and 104 now), run from the Atlas root, where this checkout is `repos/mnemosyne`:
  `python -I -c "import sys;sys.path.insert(0,'scripts');import importlib.util as u;s=u.spec_from_file_location('c','scripts/atlas-conformance.py');m=u.module_from_spec(s);sys.modules['c']=m;s.loader.exec_module(m);[print(f,m.manifest_body_lines(open(f,encoding='utf-8').read())) for f in sys.argv[1:]]" repos/mnemosyne/crates/mnemosyne-arena/src/segment/pool.rs repos/mnemosyne/crates/mnemosyne-backend/src/backends/cuda.rs repos/mnemosyne/crates/mnemosyne-core/src/types/page.rs`;
  `git grep -nE 'include!|#\[path|^[a-z_]+!(\(|\[|\{)' -- <the three paths relative to this repository>` prints nothing (seven `impl_has_segment_pool!` lines of `pool.rs` today), so a body cannot hide behind `include!`, a `#[path]` module or a line-leading, lowercase-and-underscore macro call; the pattern misses path-qualified (`crate::m!(`), indented and digit-named calls and a call with a space before its delimiter (`name! {`), and prints nothing when a path is missing, so run it at a checkout of the judged revision and confirm the three files exist;
  `cargo nextest list -p mnemosyne-memory-core -p mnemosyne-arena -p mnemosyne-backend` names the same tests before and after; no `pub` item changes path (`cargo semver-checks` clean).
  **Next step:** one leaf per operation family: `pool.rs` the `BackendPools` type and the `HasSegmentPool` impls, `cuda.rs` the `CudaAllocOps` trait and the `impl_device_tier_backend` and `impl_cuda_memory_backend` macros, `page.rs` the `Page` constructors and `impl` blocks beside `init`, `occupancy` and `reclaim`; one PR each, at most 400 changed lines.
  basis: origin/main 656a6c105ef49beaa962d06f379cf1014ae438eb.

<a id="MN-SCRATCH-RELEASE-2026-09-03"></a>
### MN-SCRATCH-RELEASE-2026-09-03 — bound Apollo worker scratch retention — todo
  priority: tightening; milestone: M-core-allocation; status: todo; needs: none; scope: `crates/mnemosyne-arena/src/scratch/`.
  Folded from retired `checklist.md` (owner: unclaimed).
  - Measure Apollo's long-lived worker scratch retention and confirm the second pass remains allocation-free.
  - Select the consumer-controlled reclamation trigger without adding work to the `with_scratch` steady-state path.
  - Verify release behavior with a paired retention/allocation probe.

<a id="MN-436-CLOSEOUT"></a>
### MN-436-CLOSEOUT — collect hosted full-suite Miri result for MN-436 — todo
  priority: correctness; milestone: M-core-allocation; status: todo; needs: MN-LOCAL-MIRI-TREE, MN-PROF-MIRI-FRAMES; scope: `.github/workflows/ci.yml`.
  Folded from retired `checklist.md` (owner: codex; the provenance-recovery and raw-projection steps are already complete).
  - Collect the hosted full-suite Miri result, then close the lease and board item with the merged source commit.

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
  priority: correctness; milestone: M-core-allocation; needs: MN-LOCAL-MIRI-TREE, MN-PROF-MIRI-FRAMES; scope: `crates/mnemosyne/tests/global_alloc_tests/`, `crates/mnemosyne/tests/counting_allocator.rs`, `.github/workflows/ci.yml`.
  **Blocker:** rust-lang/miri#2686, "Refresh provenance of global allocator" (`gh issue view 2686 -R rust-lang/miri --json title,state` prints state OPEN at the basis). Under Stacked Borrows the facade's `dealloc` and in-place `realloc`
  receive std's narrowed pointers and write past them (ADR 0012, Miri fact 3), so facade Stacked Borrows coverage stays zero. **Re-open trigger:** the same command prints state CLOSED.
  **Outcome:** `global_alloc_tests` passes Miri under Stacked Borrows with `leak::` included (it needs MN-PROF-MIRI-FRAMES; only `policy::test_cuda_backends` stays out, as in MN-LOCAL-MIRI-TREE), and `counting_allocator` wraps `Mnemosyne` under Miri, dropping its `cfg(miri)` `System` inner (`counting_allocator.rs:24,28,35`).
  **Acceptance:** `MIRIFLAGS=-Zmiri-disable-isolation cargo +nightly miri nextest run -p mnemosyne-memory --profile miri -E 'binary(global_alloc_tests) & not test(=policy::test_cuda_backends)'` passes and `cargo +nightly miri nextest list` with that filter names `leak::test_leak_detector_integration`;
  the CI `miri` job has that step (`git grep -nF "binary(global_alloc_tests) & not test(=policy::test_cuda_backends)'" -- .github/workflows/ci.yml` prints two lines: the Tree Borrows step of MN-PROF-MIRI-FRAMES and this one);
  `git grep -nE "cfg\((not\()?miri" -- crates/mnemosyne/tests/counting_allocator.rs` prints nothing (3 lines at the basis); the comments citing this ID (`ci.yml`, `counting_allocator.rs:8-13`) are rewritten: `git grep -n "MN-LOCAL-MIRI-UB" -- crates .github` prints nothing.
  **Next step:** none until the blocker clears; then add the step and run the acceptance command.
  basis: origin/main 9dc65dd0263f00bc8fb7ee7dcfde2d06e51feb78.
