# mnemosyne Atlas v1 release handoffs

## Memory 0.18.0-alpha.7 [minor]

- [x] [minor] Add sole-owner observation and checked projection (#498).
- [ ] [minor] Qualify the published API with Coeus copy-on-write storage.

## Core 0.10.0-alpha.1 and Memory 0.18.0-alpha.6 [arch]

- [x] [arch] #474 Share fixed storage and backing policies across Core,
  Arena and Memory while retaining the hosted allocator binding.
- [x] [arch] #474 Verify distinct allocator instances, original layouts
  after remote release and a standalone ARM library build.
- [ ] [arch] #474 Verify packaged Horae and Harmonia on both targets,
  then check the published graph before adoption.

## Freestanding design [arch]

- [x] [arch] Record #474 design constraints in [ADR 0016](adr/0016-fixed-regions.md).
- [x] [arch] Ryan Clanton approved ADR 0016 on 2027-01-01.

## Memory 0.18.0-alpha.5 [arch] — scratch ownership

- [x] [arch] Record ADR 0015 approval and integrate #473 and #476.
- [x] [arch] Verify host isolation, nested reuse, iterator ownership,
  oversized alignment, remote destruction and conversion provenance.
- [ ] [arch] Verify the complete packaged graph, registry identities and
  the public hook test from a clean consumer before downstream adoption.

## Memory 0.18.0-alpha.4 [minor] — initialized storage

RegionSlice owns a fixed initialized region. It drops only the initialized prefix
on failure and retains the original allocation through remote release. Verify
Horae #198 and Harmonia #159 against the packaged provider before rollout.

Atlas audited [`789168ac`](https://github.com/ryancinsight/mnemosyne/commit/789168ace016a03adce4003e0360488f003918ce) on 2026-12-02. Default [`16991fe8`](https://github.com/ryancinsight/mnemosyne/commit/16991fe8c3e6e7935d181342c1a688c9a5870270) is a separate candidate (Merge pull request #289 from ryancinsight/fix/mnemosyne-heap-miri-test-helpers). Compare its manifest changes before moving Atlas. Start with **Memory 0.10.x → 0.11.x; component versions independently** and choose exact package candidate numbers through the local release plan.

[Atlas provider and consumer contracts](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/README.md#provider-changes-and-consumer-acceptance) · [Atlas patch sprint checklist](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md) · [Full crate dependency inventory](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/dependencies.tsv)

## Memory 0.18.0-alpha.3 [minor] — byte layout checklist

- [x] [minor] #480 Check invalid and empty layouts, boundary writes and remote release after thread exit.
- [ ] [minor] Validate the packaged provider with Apollo's lane tests and confirm registry availability before downstream adoption.

## Memory 0.18.0-alpha.2 [minor] — shared endpoint checklist

- [x] [minor] Verify extended alignment, remote unwind and the original
  release address under both Miri models (#472).
- [ ] [minor] Qualify the registry-only Moirai pool and deque with the
  same Memory identity after the prerequisite packages publish.

- [x] [minor] Check the strong-count transitions under Loom, the allocation
  under both Miri borrowing models and the real Moirai scheduler in isolation.
- [ ] [minor] Verify hosted gates and an authorized registry release before
  switching Moirai pins. Preserve the independent stable roadmap gates.

## Dependency backlog

- Incoming gates **F01, F03**. Inspect the actual dependency version, source and activated feature before changing a product path.
- Outgoing gates **F03**. Replay Moirai task churn, Apollo scratch, Coeus buffers and Kwavers/RITK pool paths with local component package identity and memory evidence.

## Release checklist

### Arena 0.15.0-alpha.2 [arch]

- [x] [patch] Verify the natural alignment example in a separate consumer (#477).
- [x] [patch] Count zero-sized vector and pool requests against a positive control (#471).
- [x] [patch] Verify rejected growth, callback unwind and the combined complex scratch feature contract (#460, #461).
- [ ] [arch] Verify these contracts in a clean consumer of the published prerelease.
- [ ] [patch] Track huge-pool cache reuse separately in #462 and #465.

### Core 0.9.3 [patch]

- [x] [patch] #482 separate Core feature selection from hosted workspace
  defaults and restore Arena, Local and Heap manifests.

- [x] [patch] Compile Core alone with defaults disabled at the Rust 1.95
  floor on aarch64-unknown-none. Verify hosted workspace features.
- [ ] [patch] Recheck the pending package set and release authorization before merging.
- [ ] [patch] Repeat from the published package in an external consumer
  before changing the Moirai minimum (#474).

### Workspace qualification

- [ ] Select the next local patch or an existing artifact for evidence-only work. Record the source, resolved crate graph and acceptance target for allocator ownership, alignment, failure recovery and task memory.
- [ ] Close the required incoming gates for the selected crate and run the normal product path. Record native target/device, independent oracle and clean consumer evidence where required.
- [ ] Close the named outgoing handoffs. Record the reviewed artifact or Git revision, consumer lock, enabled feature and acceptance output. Repeat when a dependency or support claim changes.
- [ ] Close the next local minor gate with the compatible provider adoption and publish rehearsal where applicable. Record an individual row for each additional patch sprint and use the local release ledger for the package version.
- [ ] At beta freeze the supported crate, file, binding or application contracts. At RC rerun required consumer and platform paths against the exact release artifacts. Promote the stable line when its local and Atlas handoff exits pass.

## Atlas sprint checkpoints

Use these integration sprint numbers when recording cross-repo evidence. Add the actual local package version, exact revision and target in the same record. The member’s release ladder determines which local patch or minor carries each change.

| Atlas sprint | Deliverable or consumer proof |
| --- | --- |
| [v0.1.2](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v01x--establish-the-scope-exact-baseline-and-owners) | Check Atlas pin vs local release branch and record any source or manifest drift. |
| [v0.2.1](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v02x--freeze-the-first-provider-contracts) | Qualify Eunomia subnormal integer powers and scalar layout at the Rust floor (F01). |
| [v0.2.3](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v02x--freeze-the-first-provider-contracts) | Prove Themis topology fallback, affinity and deterministic failure behavior (F03). |
| [v0.2.4](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v02x--freeze-the-first-provider-contracts) | Prove Melinoe branded disjoint partitions and the declared atomic target floor (F03). |
| [v0.2.5](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v02x--freeze-the-first-provider-contracts) | Prove Mnemosyne alignment, ownership, reclamation and failure rollback under its real callers (F03). |
| [v0.2.6](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v02x--freeze-the-first-provider-contracts) | Qualify Hermes scaled CSR ISA dispatch with independent CPU reference and fallback (F03). |
| [v0.7.1](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v07x--qualify-cross-product-interoperability-and-distribution) | Dry-run the exact publishable package closure or rebuild the declared Git source from an external checkout. |
| [v0.9.3](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v09x--prepare-stable-candidates-and-the-graph-freeze) | Compare the supported public API and file compatibility against the local release baseline. |
| [v0.9.4](https://github.com/ryancinsight/atlas/blob/a126c0e81cb5838f98be61808035f0dcd23b8423/docs/coordination/v1-release/sprints.md#v09x--prepare-stable-candidates-and-the-graph-freeze) | Install the declared artifacts independently and retain consumer feature, version and source evidence. |

## Crates at the audited pin

| Package | Version | Publication setting | Local required dependencies |
| --- | --- | --- | --- |
| [`mnemosyne-arena`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-arena/Cargo.toml) | 0.7.2 | publish permitted by manifest | `mnemosyne-backend`, `mnemosyne-memory-core` |
| [`mnemosyne-backend`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-backend/Cargo.toml) | 0.6.0 | publish permitted by manifest | `mnemosyne-memory-core` |
| [`mnemosyne-benchmarks`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-benchmarks/Cargo.toml) | 0.2.0 | publish=false | `mnemosyne-arena`, `mnemosyne-backend`, `mnemosyne-build-util`, `mnemosyne-local`, `mnemosyne-memory`, `mnemosyne-memory-core`, `mnemosyne-prof` |
| [`mnemosyne-build-util`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-build-util/Cargo.toml) | 0.2.1 | publish permitted by manifest | — |
| [`mnemosyne-c-shim`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-c-shim/Cargo.toml) | 0.3.3 | publish permitted by manifest | `mnemosyne-backend`, `mnemosyne-local`, `mnemosyne-memory-core`, `mnemosyne-prof` |
| [`mnemosyne-decay`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-decay/Cargo.toml) | 0.3.3 | publish permitted by manifest | `mnemosyne-arena`, `mnemosyne-backend`, `mnemosyne-memory-core` |
| [`mnemosyne-fuzz`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/fuzz/Cargo.toml) | 0.0.0 | publish=false | `mnemosyne-c-shim`, `mnemosyne-memory-core` |
| [`mnemosyne-hardened`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-hardened/Cargo.toml) | 0.2.1 | publish permitted by manifest | `mnemosyne-memory-core` |
| [`mnemosyne-heap`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-heap/Cargo.toml) | 0.7.0 | publish permitted by manifest | `mnemosyne-arena`, `mnemosyne-backend`, `mnemosyne-local`, `mnemosyne-memory-core`, `mnemosyne-prof` |
| [`mnemosyne-local`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-local/Cargo.toml) | 0.7.0 | publish permitted by manifest | `mnemosyne-arena`, `mnemosyne-backend`, `mnemosyne-build-util`, `mnemosyne-decay`, `mnemosyne-memory-core`, `mnemosyne-prof` |
| [`mnemosyne-memory`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne/Cargo.toml) | 0.10.2 | publish permitted by manifest | `mnemosyne-arena`, `mnemosyne-backend`, `mnemosyne-decay`, `mnemosyne-local`, `mnemosyne-memory-core`, `mnemosyne-prof` |
| [`mnemosyne-memory-core`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-core/Cargo.toml) | 0.3.0 | publish permitted by manifest | — |
| [`mnemosyne-prof`](https://github.com/ryancinsight/mnemosyne/blob/789168ace016a03adce4003e0360488f003918ce/crates/mnemosyne-prof/Cargo.toml) | 0.2.1 | publish permitted by manifest | `mnemosyne-build-util`, `mnemosyne-memory-core` |
