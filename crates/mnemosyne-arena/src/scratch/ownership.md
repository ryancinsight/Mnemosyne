# Aligned scratch storage contract

Proposed by [ADR 0015](../../../../docs/adr/0015-scratch-ownership.md).
This describes a candidate interface and its acceptance criteria.

## Ownership and representation

The policy travels with the owner through vectors, consuming iterators,
pool slots, overflow borrows and banks. Drains borrow that owner. Keep
the actual allocator value for its entire allocation lifetime. No provider
lookup uses TLS at release. The provider may internally use the releasing
thread's caches. Require the corresponding Send and Sync bounds on the
allocator as well as the element. A pool remains single-threaded and `!Sync`. Nested borrows use distinct
slots and overflow storage.

Use the same policy at the facade root, in nested modules, in the literal
macro and in associated constructors. Check macro expansion from another
crate because an Arena-defined macro resolves its own crate paths. Preserve
const initialization of empty thread-local pools. No allocation occurs
until a nonempty request. Heap initialization and hook implementations must
not reenter bound scratch.

## Layout and transitions

Let c be capacity, n initialized length, b element size, A the maximum of
natural and requested scratch alignment and S the provider alignment ceiling.
Maintain n ≤ c. Check c × b, layout rounding and length addition independently.

- For c × b = 0 keep an aligned dangling pointer. No release is owed.
- For ordinary layouts the base is the payload. Reallocate only with the
  same provider and alignment. Preserve the initialized prefix.
- For A > S with power-of-two alignments, an S-aligned base has residue
  kS modulo A. Padding to the next A boundary is at most A − S. Retain
  the original base and reconstruct the exact backing layout from c.
  A resize can change the payload offset. Allocate first, copy only the
  retained initialized prefix and release the old base after success.
  Never pass an interior pointer to realloc or dealloc.
- Discard growth copies no bytes. Publish length and retention targets
  only after admission. On layout rejection or recoverable allocation
  failure the old owner remains unchanged. Preserve the existing infallible
  allocation-error contract. Unwind restores borrow depth.
- Raw transfer is legal only with proof of identical allocator identity,
  base, size, alignment, initialized prefix and release contract. Matching
  layout alone is insufficient. Keep process Vec and Box transfers under
  the existing exact-fit rules only for the process policy. Copy at a
  foreign ownership boundary or borrow when the consumer needs a view.

## Verification

Exercise cold growth, warm reuse with changed data, shrink, discard,
nesting past the slot limit, unwind and remote destruction. Compare exact
base addresses, requested layouts, retained bytes and host/provider counts
in isolated binaries. Verify ordinary and extended alignment, zero-sized
elements, last writable bytes, overflow, and both conversion directions.
Use the existing public entry points with default and minimal features.
Run Miri under both borrowing models, check optimized code for static
dispatch and compare warm allocation counts and throughput with the base.
Verify a clean registry consumer with a distinct process allocator before
switching downstream pins.
