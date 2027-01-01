# ADR 0016: Give fixed regions a freestanding owner in Core

- Status: Accepted (Ryan Clanton, 2027-01-01)
- Class: `[arch]`
- Date: 2027-01-01
- Tracking issue [#474](https://github.com/ryancinsight/Mnemosyne/issues/474)

## Context

Horae and Harmonia support a library build on aarch64-unknown-none.
Memory 0.18.0-alpha.5 retains hosted thread-local state even when defaults
are disabled. Core 0.9.3 removes a separate topology dependency on std.
That patch alone cannot supply initialized regions to either library.

## Decision

Move fixed byte, typed and initialized ownership into Core. Move ADR 0015's
shared backing layout and sealed allocation policies down with them.
Arena and Memory should depend on Core without a reverse dependency.
The hosted binding must always use Mnemosyne, including with defaults off.
A freestanding application supplies its platform allocator to Core. Consumer
libraries must neither register a global allocator nor implement their own
allocation, alignment or destruction logic.

Preserve the hosted constructors and their type inference. Select a concrete
policy at compile time. Store the actual allocator in the owner. The Process
and Mnemosyne bindings preserve the two-word typed owner. An over-aligned
zero-sized policy can introduce padding. Move a supplied allocator into
the owner explicitly. Reserve ConstAllocator::INITIAL for convenience
constructors requiring const initialization. A stateful allocator must survive
moves and be available for the final release. Never synthesize a replacement
from Default. Require transfer and sharing bounds on both element and policy.

## Alternatives and consequences

A second implementation in each consumer would split the ownership proof.
Moving hosted TLS into Core would reintroduce the dependency on std.
A process-wide override would change unrelated application allocations.
The proposed split requires coordinated Core, Arena and Memory releases
and a check of all public type paths before publishing.

See the [storage contract](../../crates/mnemosyne-core/fixed-regions.md)
for failure handling, provenance, release and integration tests.
