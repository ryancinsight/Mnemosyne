# ADR 0015: Bind aligned scratch storage to its allocating provider

- Status: Proposed
- Date: 2027-01-01
- Class: `[arch]`
- Tracking issue [#471](https://github.com/ryancinsight/Mnemosyne/issues/471)

## Context

Atlas libraries run inside hosts that own their global allocator. At
e7d36e9 the Memory facade exports Arena's scratch types unchanged. Calling
`alloc::alloc` there selects the process allocator. A warm reuse measurement
cannot identify who owns the retained buffer. See the [measured contrast](../../gap_audit.md#scratch-provider-admission).

## Proposed decision

Keep one vector, pool and bank implementation in Arena. Parameterize the
storage owner by a sealed compile-time policy. Provide the process policy
for the existing standalone Arena contract and a bound policy carrying a
concrete `GlobalAlloc` value. Memory selects the latter with its zero-sized
`Mnemosyne` allocator. Arena never imports Memory or calls back into the
facade during allocator initialization. The existing allocator contract
supplies allocation, zeroing, resizing and release. Do not expose a second
unsafe extension trait.

Use the same checked backing-layout and payload-offset logic for Region
and bound scratch. Place this logic below both callers. Retain the base,
capacity, initialized length and policy in the owner. Preserve the current
three-word representation for the process and Mnemosyne policies. An
over-aligned zero-sized policy can itself require padding. The
[storage design](../../crates/mnemosyne-arena/src/scratch/ownership.md)
defines the transfer and validation rules.

## Alternatives

- Installing Mnemosyne globally changes the embedding application's allocator
  and hides bypasses in libraries.
- A second growable container built over Region duplicates growth, conversion,
  initialization, nesting and release behavior.
- Moving the entire pool into Memory removes standalone Arena support.
  Referencing the facade from Arena creates a dependency cycle.

## Migration and release

Require sign-off before implementation. Integrate the zero-byte rules of
#476 and the extended-alignment correction of #473 first. Treat the change
in facade ownership and conversion semantics as breaking. Coordinate new
pre-1.0 Arena and Memory versions and migrate all in-workspace callers.
Qualify the public migration path and document any versioned deprecation
interval before release. Do not silently reinterpret an old allocation.

Update Atlas callers including Apollo, Leto, Moirai, Hephaestus and
[Helios](https://github.com/ryancinsight/helios/issues/316) against the
published provider graph. Verify both direct and transitive features.
Freestanding ownership remains a separate dependency under #474.
