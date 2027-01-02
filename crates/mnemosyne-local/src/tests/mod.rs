#![cfg_attr(
    test,
    expect(
        clippy::unwrap_used,
        reason = "MNEM-UNWRAP-1: test scope, an unmet precondition in a test is a test failure"
    )
)]

use super::*;
use core::ptr::NonNull;
use mnemosyne_backend::MemoryBackendWrapper;
use mnemosyne_core::constants::{
    ALLOC_PAGE_BYTES, MAX_ALLOC_SIZE, PAGE_SHIFT, PAGES_PER_SEGMENT, SEGMENT_SIZE,
};
use mnemosyne_core::policy::StandardPolicy;
use mnemosyne_core::types::{Block, Segment};

mod allocation;
mod const_and_per_cpu;
mod corruption;
mod double_free;
mod large_zero_init;
mod medium_slabs;
mod provenance;
mod small_zero_init;
mod usable_size;
mod validation;
