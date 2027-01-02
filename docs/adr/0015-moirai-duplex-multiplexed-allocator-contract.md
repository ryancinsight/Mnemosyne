# ADR 0015: Moirai duplex and multiplexed allocator contract

- Status: Proposed
- Date: 2027-01-01
- Class: [arch] [minor]

## Context

Mnemosyne currently coordinates cross-thread frees, orphan handoff, pool
reclamation, and memory-domain accounting through separate, mostly one-way
primitives: atomic free-list pushes per page, global segment/orphan stacks,
bounded linear scans over `full_pages` (capped at 16 entries in `alloc_cold_raw`),
periodic decay timers, and direct reads of `AtomicDomainBudget`. Meanwhile,
Moirai has converged on a small set of reusable concurrency contracts:

- unified work-class scheduling and bounded idle-hook admission (Moirai ADR 0005
  and ADR 0051);
- `!Sync` producer/consumer roles with one-sided cached opposite indices and
  borrowed SPSC halves (Moirai ADR 0025 and ADR 0026);
- bind-reply-before-dispatch ordering across remote boundaries (Moirai ADR 0071);
  and
- bounded per-stream credit/window multiplexing over a shared carrier without
  head-of-line blocking (Moirai ADR 0075).

As heterogeneous CPU/accelerator workloads share both `HOST_UNIFIED` memory
and discrete device reservations, uncoordinated one-way signals create four
pressures:

1. **Missing reverse flow control.** Workers pushing remote frees or acquiring
   host/device transfer leases lack a typed return path for slab credit,
   backpressure, and hardware fence-completion receipts.
2. **Avoidable cache-line ping-pong.** Polling shared atomic indices or domain
   headroom on every slow-path transition drags remote lines across cores even
   when ample credit remains.
3. **O(N) readiness discovery.** Linear `full_pages` scans and blind decay
   timers burn cycles checking idle classes and pools rather than dispatching
   directly to signaled work.
4. **Thread and arena bloat.** Unbound per-thread shard retention and separate
   per-device maintenance threads inflate RSS and compete with Moirai's unified
   worker pool, while sharing a single unwindowed arena across components
   risks head-of-line blocking during bulk teardown.

This ADR defines Mnemosyne's duplex and multiplexed allocator contract aligned
with those Moirai patterns while preserving Mnemosyne's hot-path latency
budget, policy isolation, `no_std` core, and Atlas provider boundaries. It
anchors tracking issues `#515`, `#516`, `#517`, `#518`, `#519`, `#521`, and
`#523`.

## Decision

Adopt five bounded, lock-free, zero-`dyn` bidirectional and multiplexed
mechanisms across cold/cross-thread/device coordination paths, leaving the
same-thread small-alloc/free hot path unchanged.

### 1. Bidirectional duplex signal channels (`DuplexSignalPair`)

Cross-boundary Worker↔Arena and Host↔Device coordination uses a typed,
fixed-capacity `DuplexSignalPair` rather than ad-hoc one-way queues:

- **Forward channel:** batched remote-free return descriptors and transfer
  lease grants.
- **Reverse channel:** slab credit refills, pressure/backpressure signals, and
  hardware fence-completion receipts.

All lease-bearing dispatches follow Moirai ADR 0071's
bind-reply-before-dispatch ordering: the initiator binds and owns its reverse
completion/credit receiver before publishing any forward transfer lease or
remote work descriptor. If receiver binding fails, no lease or work is
dispatched. Receiver state is released on every exit path, preventing lost
fence receipts or leaked slab credits without sleeps or unbounded retry loops.

### 2. One-sided `!Sync` cached opposite indices and local credit windows

Modeled on Moirai ADR 0025 and ADR 0026, each channel endpoint and per-worker
domain admission helper uses `!Sync`, single-owner local caches:

- `CachedSpscSignalRing`: each half maintains a `Cell<usize>` mirror of the
  opposite atomic cursor and refreshes the remote cache line only when the
  cached snapshot indicates full (producer) or empty (consumer). Because only
  the opposite endpoint advances its own cursor, a stale mirror can only
  **understate** available slots or queued items; it never fabricates capacity
  or items. Scoped deployments reuse borrowed split halves without `Arc`
  refcount traffic.
- `DomainBudgetCache<'a>`: borrows an `&'a AtomicDomainBudget` and caches a
  bounded local reservation/credit window. Stale local state only understates
  remaining headroom, never authorizing bytes past `hard_limit_bytes`. When
  the backing domain reports `DomainPressure::High` or
  `DomainPressure::Critical`, the cache bypasses deferred batching and sheds
  unused credit back to the shared budget immediately so peer subsystems see
  recovered headroom without delay.

### 3. Zero-`dyn` O(1) readiness multiplexing (`ShardWakeMask`)

Replace linear `full_pages` scans in cold paths and blind maintenance polling
with a 64-byte cache-line-isolated `AtomicU64` wake mask, `ShardWakeMask`:

- **Bits `0..52`:** one-to-one with Mnemosyne's `NUM_SIZE_CLASSES` (`52`) small
  size classes, marking classes with newly freed remote blocks or drained
  pages ready for O(1) discovery via `trailing_zeros`.
- **Control/event bits (within bits `52..64`):**
  - `DeviceFenceReady` — a hardware fence receipt landed on a reverse channel
    and dependent device/staging extents may be recycled.
  - `DomainPressureHigh` — a regulated memory domain entered `High` or
    `Critical` pressure, triggering immediate cache shedding and reclaim.
  - `DecayDue` — adaptive decay hysteresis elapsed for eligible segments or
    huge mappings.
  - `OrphanAvailable` — policy-compatible orphaned segments are queued for
    adoption.
  - `SlabCreditReturned` — reverse slab credit arrived, unblocking waiting
    refills.
  - `ExternalFlushRequested` — an explicit flush or teardown request requires
    draining pending caches.
- Remaining bits in `52..64` stay reserved (must be zero until assigned).

Producers set bits with `Release` (or relaxed hint paired with the queue's
publication barrier as specified per signal); consumers swap/clear bits and
drain signaled classes/handlers through static match dispatch with zero
`dyn` trait objects or heap allocation.

### 4. M:N worker-pinned shard and unified idle-hook maintenance multiplexing

Instead of allocating one permanent shard per OS thread that ever touches the
allocator or spawning dedicated per-device decay threads:

- Multiplex `M` logical tasks/streams onto `N` warm, worker-pinned shards
  (preserving policy separation under ADR 0001).
- Multiplex allocator maintenance (host decay, orphan drain, fence-gated
  staging recycle, domain-credit flush) as zero-sized-type-tagged maintenance
  classes onto Moirai ADR 0005's unified thread scheduler and ADR 0051's
  bounded idle-hook registry (16 process-wide slots, no heap allocation,
  explicit `IdleHookRegistrationError::CapacityExhausted` handling on
  registration).
- Idle hooks remain strictly non-blocking, panic-free, and non-recursive, and
  do not act as guaranteed shutdown finalizers; explicit teardown still drains
  owned resources deterministically.

### 5. Bounded multi-component arena multiplexing

Modeled on Moirai ADR 0075's isolated per-stream receive windows over a shared
connection, multiple logical heaps or runtime components may share an
underlying `MemoryDomainId::HOST_UNIFIED` pool or planned discrete `ReservationArena`s (#514)
through isolated byte windows enforced by `AtomicDomainBudget`:

- Each logical component holds a bounded reservation window against the shared
  domain ceiling (`SoftLimitBytes` / `HardLimitBytes`) so one component's burst
  cannot starve peers or oversubscribe physical memory.
- Components own disjoint segment chains, enabling independent O(segments) bulk
  teardown without stalling or scanning allocations belonging to other
  components (no head-of-line blocking).

## Guardrails and rejected alternatives

- **Preserve the ~3–4 ns hot path.** Same-thread small-alloc and small-free
  operations remain strictly channel-free direct shard pointer arithmetic.
  `DuplexSignalPair`, `ShardWakeMask`, and `DomainBudgetCache` are touched only
  on cross-thread, cold, refill, fence, or pressure-transition paths.
- **No channels inside `GlobalAlloc`.** `GlobalAlloc` entry points must never
  allocate, block, lock unboundedly, or invoke `dyn`-dispatched channels. Core
  primitives stay `no_std` compatible and panic-free under workspace
  `deny(unwrap_used, expect_used)` (routing unrecoverable metadata corruption
  through `mnemosyne_core::abort::abort_on_corruption`).
- **Preserve ADR 0001 policy isolation.** Incompatible
  `AllocPolicy::ENABLE_FREE_LIST_ENCRYPTION` modes (e.g. `HardenedPolicy` vs.
  `StandardPolicy` / `SecurePolicy`) must never be multiplexed onto the same
  page or segment, whether via M:N shard pooling, orphan handoff, or
  `SlabCreditReturned` recycling.
- **Preserve ADR 0012 provenance rules.** Cross-thread metadata reads continue
  using raw `*const Segment` projections and the segment registry rather than
  whole-header `&Segment` references or exposed caller provenance.
- **Rejected alternatives:**
  - *Routing same-thread frees through an SPSC ring:* rejected because it
    adds cursor checks and indirection to the ~3–4 ns hot path for no benefit.
  - *One background decay/reclaim thread per device or arena:* rejected because
    it multiplies OS threads, wakes idle cores on blind timers, and bypasses
    Moirai ADR 0005/0051's unified worker scheduler.
  - *`dyn`-dispatched event handlers or `Arc<dyn Signal>` readiness lists:*
    rejected because dynamic dispatch breaks `no_std` zero-cost static routing
    and risks hidden allocation on allocator paths.
  - *Send-before-bind lease dispatch with retry loops:* rejected because it
    reintroduces the race Moirai ADR 0071 eliminated.
  - *Relaxing `DomainBudgetCache` to optimistic credit borrowing:* rejected
    because stale optimism can overshoot `hard_limit_bytes` and defeat shared
    `HOST_UNIFIED` pressure regulation.

## Ecosystem boundaries

- **Mnemosyne core & `GlobalAlloc` (`no_std`).** Mnemosyne remains the lowest
  allocator provider in the Atlas stack. Core synchronization, budgets, byte
  roles, and wake masks live in `mnemosyne-core` without `std` or runtime
  dependencies.
- **Moirai (ADR 0005, 0025, 0026, 0051, 0071, 0075).** Moirai owns scheduling,
  idle-hook admission, generic transport/channel abstractions, and launch
  shaping. Mnemosyne mirrors those concurrency laws for internal allocator
  coordination without inverting dependencies onto `moirai` in
  `mnemosyne-core`.
- **Accelerator topology & WGPU (Atlas ADR 0002, Atlas ADR 0003, Mnemosyne
  ADR 0003).** `Registers`, `SharedMem`, and `Sram` remain launch-time
  budget-only tiers (consumed through `moirai-gpu`'s re-export of
  `mnemosyne_core::KernelResourceBudget` and tile budgets), never
  host-allocated pools. WGPU raw-pointer callback backends remain removed;
  WGPU buffer ownership stays in Hephaestus. Inter-process single-owner device
  context coordination remains in Moirai's accelerator route rather than inside
  Mnemosyne.
- **Telemetry vs. statistics (`tyche`, Atlas ADR 0026).** Mnemosyne never
  depends on `tyche`. Mnemosyne owns raw allocator instrumentation and counters
  only: `MemoryStats`, `BackendMemoryStats`, `HugePoolStats`,
  `SegmentPoolStats`, `ThreadAllocatorStats`, `BinSnapshot`, `BinStatsWindow`
  deltas, and raw `mnemosyne-prof` sample records (`Sample`). `tyche` owns
  statistical estimators, percentiles, confidence intervals, regression, and
  uncertainty quantification computed over those emitted streams.
- **Units & byte roles (`aequitas`, Atlas ADR 0021).** Byte-role migration
  follows a staged Expand-Contract rollout:
  1. `0.17.x` — additive byte-role newtypes and typed accessors with full
     backwards compatibility (e.g. `DecommittedTailBytes` in `#521`).
  2. `0.18.0` — opt-in `aequitas` feature gate plus deprecations of superseded
     raw-scalar boundaries.
  3. `0.20.0` — breaking byte-role signature flips and removal of deprecated
     compatibility surfaces.

  `core::time::Duration` remains canonical for sub-second durations; any shared
  `DataRate` / `InformationRate` unit vocabulary is upstreamed to `aequitas`
  first rather than coined locally in Mnemosyne.

## Verification and rollout

Implementation is tracked incrementally across `#515`, `#516`, `#517`, `#518`,
`#519`, `#521`, and `#523`:

- **Phase 1 (`0.17.x`, additive):** introduce non-breaking byte-role types and
  typed accessors (`#521`, starting with `DecommittedTailBytes` wrapping the
  private `Segment` field while preserving layout `const` assertions and all
  existing `pub` methods) alongside foundational `no_std` wake-mask and
  cached-budget primitives.
- **Phase 2 (`0.18.0`, opt-in integration):** wire opt-in `aequitas` gating and
  deprecations, connect `DuplexSignalPair` / `ShardWakeMask` / idle-hook
  maintenance multiplexing, and validate M:N shard pooling under policy
  isolation tests.
- **Phase 3 (`0.20.0`, contract cleanup):** flip deprecated raw-scalar
  signatures to typed byte roles and remove superseded compatibility paths.

Required verification gates before moving this ADR to `Accepted`:

1. **Model checking (Loom):** exhaustive interleaving tests for
   `DuplexSignalPair` bind-before-dispatch ordering, `CachedSpscSignalRing`
   one-sided staleness, `ShardWakeMask` lost-wake freedom, and
   `DomainBudgetCache` `High`/`Critical` shed handshakes.
2. **Stacked/Tree Borrows (Miri):** pass core/local/arena suites confirming
   strict provenance, `!Sync` half isolation, and raw-pointer `Segment`
   projections (respecting ADR 0012's documented facade boundary).
3. **Layout and `no_std` checks:** preserve all `Segment` layout `const`
   assertions and verify `--no-default-features` builds, `#![deny(missing_docs)]`,
   and workspace Clippy `pedantic` + `unwrap_used`/`expect_used` gates.
4. **Performance gates:** Criterion comparisons confirming no regression on the
   ~3–4 ns same-thread small-alloc/free hot path and measuring improvement on
   cold full-page discovery and cross-thread free drain paths.
5. **Policy and teardown checks:** verify ADR 0001 encryption-mode isolation
   under M:N reuse and independent O(segments) bulk teardown across
   multiplexed `AtomicDomainBudget` windows.
