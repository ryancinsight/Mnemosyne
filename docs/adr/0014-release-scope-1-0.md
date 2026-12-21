# ADR 0014: Mnemosyne release scope for 1.0

- Status: Accepted
- Date: 2026-11-10 (version ladder revised 2026-12-21)
- Class: `[arch]` `[minor]`

## Context

Mnemosyne (`mnemosyne-memory`, workspace packages 0.10.x) is a high-performance
user-space memory allocator for the Atlas stack, providing global allocation,
policies, heaps, backends, and memory management primitives. The backlog
contains open correctness and verification items, and no milestone ladder
exists to 1.0.

## Decision

Adopt a three-milestone ladder to 1.0 recorded in `backlog/milestones.md`:

- **M-core-allocation** (0.11.0): users allocate and free memory through the
  global allocator and core heap/arena primitives with verified behavior.
- **M-policies-backends** (0.12.0): users apply allocation policies, backends,
  and supporting components (profiling/scratch/hardening as applicable) with
  verified contracts.
- **M-1.0** (1.0.0): stable allocator surface (authority-gated) with
  documented contracts and release gates satisfied.

### Revision 2026-12-21

The milestone versions above were overtaken: 0.11.0 and 0.12.0 shipped without
closing the milestones, and `main` was relabelled `1.0.0-rc.1` unpublished.
[docs/roadmap-1.0.md](../roadmap-1.0.md) now carries the ladder: the 0.13.x
line ships `main`'s fixes and closes M-core-allocation and M-policies-backends,
0.14.0 to 0.20.0 make the breaking API cleanup the audit found, one breaking
change per minor with qualification patches between them, and beta, RC and
1.0.0 publish on explicit approval.

## Alternatives

- Plan 1.0 as a single release: rejected because open correctness and
  verification work remains.
- Keep roadmap implicit in backlog items: rejected because stack policy
  requires a runnable capability-oriented milestone ladder.

## Consequences

- Open items carry `milestone:` assignments and feature items name the exit
  check they serve.
- Milestones close only when exit checks pass on fetched default commits; 1.0
  release/publication remains authority-gated.
- This ADR is rewritten in place as scope evidence changes.
