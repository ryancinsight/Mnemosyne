# Fixed region storage contract

Approved in [ADR 0016](../../docs/adr/0016-fixed-regions.md).

## Layout and lifetime

Validate the element count, logical layout and backing layout before
calling the provider. For alignment A above the segment alignment S,
an S-aligned base lies at a multiple of S modulo A. The distance to
the next A boundary is at most A − S. Check the addition of that padding
and preserve the original base. Never deallocate the interior address.
Empty and zero-sized payloads have aligned dangling storage and make
no requests. Their initialized element counts still govern destruction.

A guard tracks exactly the written prefix. Increment its count only after
a successful write. On unwind destroy that prefix and let the region
release the original base with the original backing layout once. After
construction expose a slice of exactly the validated length. Allocation
failure exposes no slice and triggers no release.

## Transfer

The shared block in Memory currently extracts a raw base and restores
the owner on final release. Keep that transfer specific to the stateless
Mnemosyne binding. A general consuming transfer must carry the allocator,
original base and typed count together. Byte storage must carry the full
requested Layout including runtime alignment. Reestablish the release guard before running
user destruction. Never hand a provider allocation to a process Vec.

## Application binding

Use `RegionSlice::<T>::from_fn` for the platform allocator. The hosted
Memory type fixes the policy to `Bound<Mnemosyne>`. Its constructor
selects the same Core implementation. For an application-owned allocator,
move the handle through `Bound::new` and pass the policy to `from_fn_in`
or `try_new_in`. The unsafe constructor requires storage independent
of the handle address. An arena with inline backing can move only
behind a stable reference or another stable allocation. ConstAllocator
has the same obligation for scratch owners initialized in TLS.

## Verification

Exercise exact-size and oversized alignment, overflow, empty and drop-bearing
zero-sized values, partial initialization and cross-thread final release.
Check stateful allocator identity and two-word typed owners for the
Process and Mnemosyne bindings. Allow padding for over-aligned policies.
Run both Miri aliasing models. Verify the hosted System counting test
observes thirteen distinct live allocations and matching releases for
one coupled pair and two time integrators. Require zero host traffic.

Build each no-default library for aarch64-unknown-none and link a fresh
consumer against the packaged providers with an application heap. Verify
the resulting dependency graph excludes hosted TLS. Cross-linking alone
does not verify execution on hardware.
