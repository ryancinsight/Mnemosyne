//! Atomic primitives, swappable for loom's model-checking versions.
//!
//! Under `cfg(loom)` this re-exports `loom::sync::atomic`; otherwise
//! `core::sync::atomic`. Concurrency-bearing types import atomics from here so
//! a loom model can drive the *same* code the allocator ships, rather than a
//! transcription of it that is free to drift.
//!
//! # Why a cfg and not a feature
//!
//! Loom replaces the atomic types with instrumented ones that only work inside
//! `loom::model`. The isolated `verification/loom` workspace compiles this
//! library source and sets `cfg(loom)` for its model package. The allocator
//! workspace and published allocator crates resolve only the native atomics.
//!
//! # Scope
//!
//! Only the types the modelled structures need are re-exported. Adding one is
//! deliberate: every type here widens what a loom model must account for.

#[cfg(loom)]
pub use loom::sync::atomic::{AtomicPtr, AtomicUsize, Ordering, fence};

#[cfg(not(loom))]
pub use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering, fence};
