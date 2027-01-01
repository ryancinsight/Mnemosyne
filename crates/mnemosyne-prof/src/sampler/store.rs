use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use mnemosyne_core::SampleWeight;

use super::frame_ptr::FramePtr;
use super::hasher::FastBuildHasher;
use super::stack_interner::{StackId, resolve_stack};
use crate::control::Generation;

/// Representation of a sampled memory allocation.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct Sample {
    /// Byte weight of the sample. A profile folds these weights; it does not
    /// count samples.
    pub size: SampleWeight,
    /// Interned identity of the retained stack trace (resolve via the interner).
    pub stack: StackId,
}

#[derive(Clone)]
pub(super) struct ActiveSample {
    pub(super) ptr: usize,
    pub(super) size: SampleWeight,
    pub(super) stack: Arc<[FramePtr]>,
}

const SHARDS: usize = 64;

#[repr(align(64))]
struct Shard {
    mutex: Mutex<Option<HashMap<usize, Sample, FastBuildHasher>>>,
    active: AtomicBool,
}

static ACTIVE_SAMPLES: [Shard; SHARDS] = [const {
    Shard {
        mutex: Mutex::new(None),
        active: AtomicBool::new(false),
    }
}; SHARDS];

pub(super) fn reset_active_samples() {
    for shard in &ACTIVE_SAMPLES {
        let mut lock = shard
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let retired = lock.take();
        let was_non_empty = retired.as_ref().is_some_and(|map| !map.is_empty());
        shard.active.store(false, Ordering::Release);
        if was_non_empty {
            let prev = crate::control::FREE_WORK_STATE
                .0
                .fetch_sub(1, Ordering::Release);
            debug_assert!(
                (prev & !crate::control::FREE_HOOK_BIT) >= 1,
                "FREE_WORK_STATE non-empty shard count underflowed"
            );
        }
        drop(lock);
        drop(retired);
    }
}

pub(super) fn insert_sample(generation: Generation, ptr: usize, sample: Sample) -> Option<Sample> {
    let shard = sample_shard(ptr);
    let mut lock = ACTIVE_SAMPLES[shard]
        .mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // On rejection reset owns the old stack reference. Releasing it in the
    // new generation could retire another allocation's recycled ID.
    if !generation.is_current() {
        return None;
    }
    let map = lock.get_or_insert_with(|| HashMap::with_hasher(FastBuildHasher));
    let was_empty = map.is_empty();
    let replaced = map.insert(ptr, sample);
    if replaced.is_none() && was_empty {
        let prev = crate::control::FREE_WORK_STATE
            .0
            .fetch_add(1, Ordering::Release);
        debug_assert!(
            (prev & !crate::control::FREE_HOOK_BIT) < SHARDS,
            "FREE_WORK_STATE non-empty shard count exceeded SHARDS"
        );
        ACTIVE_SAMPLES[shard].active.store(true, Ordering::Release);
    }
    replaced
}

pub(super) fn remove_sample(generation: Generation, ptr: usize) -> Option<Sample> {
    let shard = sample_shard(ptr);
    let mut lock = ACTIVE_SAMPLES[shard]
        .mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !generation.is_current() {
        return None;
    }
    let map = lock.as_mut()?;
    let removed = map.remove(&ptr);
    let became_empty = removed.is_some() && map.is_empty();
    if became_empty {
        ACTIVE_SAMPLES[shard].active.store(false, Ordering::Release);
        let prev = crate::control::FREE_WORK_STATE
            .0
            .fetch_sub(1, Ordering::Release);
        debug_assert!(
            (prev & !crate::control::FREE_HOOK_BIT) >= 1,
            "FREE_WORK_STATE non-empty shard count underflowed"
        );
    }
    removed
}

pub(super) fn active_sample_snapshot() -> Vec<ActiveSample> {
    let Some(generation) = Generation::current() else {
        return Vec::new();
    };
    let mut samples = Vec::new();
    for shard in &ACTIVE_SAMPLES {
        if !shard.active.load(Ordering::Acquire) {
            continue;
        }
        let lock = shard
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Reset drains every sample shard before recycling any interner ID.
        // Holding this lock through resolution pins the sample's reference.
        if !generation.is_current() {
            return Vec::new();
        }
        if let Some(ref map) = *lock {
            samples.extend(map.iter().filter_map(|(&ptr, sample)| {
                resolve_stack(sample.stack).map(|stack| ActiveSample {
                    ptr,
                    size: sample.size,
                    stack,
                })
            }));
        }
    }
    samples
}

#[inline]
pub(crate) fn has_active_sample_for(ptr: usize) -> bool {
    ACTIVE_SAMPLES[sample_shard(ptr)]
        .active
        .load(Ordering::Acquire)
}

#[inline]
fn sample_shard(ptr: usize) -> usize {
    // Full-avalanche finalizer spreads 64B, 4 KiB, 64 KiB, and 2 MiB aligned
    // allocations uniformly across all 64 shards instead of collapsing
    // page-aligned pointers onto shard 0.
    #[cfg(target_pointer_width = "64")]
    {
        let mut x = (ptr >> 6) as u64;
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^= x >> 33;
        x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        x ^= x >> 33;
        (x as usize) & (SHARDS - 1)
    }
    #[cfg(target_pointer_width = "32")]
    {
        let mut x = (ptr >> 6) as u32;
        x ^= x >> 16;
        x = x.wrapping_mul(0x85eb_ca6b);
        x ^= x >> 13;
        x = x.wrapping_mul(0xc2b2_ae35);
        x ^= x >> 16;
        (x as usize) & (SHARDS - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_sample_snapshot_is_detached_from_live_shards() {
        let _guard = crate::tests::lock_profiler_state();
        crate::control::reset_profiler_state();

        let ptr = 0x1000usize as *mut u8;
        let generation = Generation::current().expect("no concurrent reset");
        crate::sampler::sample_alloc_inner(generation, ptr, 64, true);

        let snapshot = active_sample_snapshot();
        assert_eq!(snapshot.len(), 1);
        assert!(has_active_sample_for(ptr as usize));
        assert_eq!(snapshot[0].ptr, ptr as usize);
        assert_eq!(snapshot[0].size.get(), 64);
        assert!(
            !snapshot[0].stack.is_empty(),
            "snapshot must retain resolved stack frames"
        );

        crate::sampler::sample_free_inner(generation, ptr);
        assert!(
            active_sample_snapshot().is_empty(),
            "live shard map must be empty after freeing the sampled pointer"
        );
        assert!(!has_active_sample_for(ptr as usize));
        assert_eq!(
            snapshot[0].size.get(),
            64,
            "snapshot must retain a value copy after the live sample is removed"
        );

        crate::control::reset_profiler_state();
    }

    #[test]
    fn sample_shard_spreads_page_and_segment_aligned_pointers() {
        for stride in [64usize, 4096, 65_536, 2 * 1024 * 1024] {
            let mut seen = [false; SHARDS];
            for i in 0..SHARDS {
                let ptr = 0x1000_0000usize.wrapping_add(i.wrapping_mul(stride));
                seen[sample_shard(ptr)] = true;
            }
            let distinct = seen.into_iter().filter(|&hit| hit).count();
            assert!(
                distinct >= SHARDS / 2,
                "stride {stride} collapsed into only {distinct}/{SHARDS} shards"
            );
        }
    }
}
