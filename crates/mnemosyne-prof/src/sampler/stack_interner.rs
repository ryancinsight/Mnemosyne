use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::frame_ptr::FramePtr;
use super::hasher::FastBuildHasher;
use crate::control::Generation;

/// Interned identity of a captured stack trace.
///
/// Samples store this `u32` handle instead of an owned `Box<[FramePtr]>`, so the
/// per-live-allocation metadata is a fixed 4 bytes regardless of stack depth and
/// the actual frame arrays are deduplicated: the leak detector's retained memory
/// scales with the number of *distinct call sites*, not the number of live
/// allocations (which can differ by orders of magnitude).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StackId(u32);

const STACK_INTERNER_SHARDS: usize = 64;
const STACK_INTERNER_SHARD_BITS: u32 = STACK_INTERNER_SHARDS.trailing_zeros();
const STACK_ID_LOCAL_BITS: u32 = u32::BITS - STACK_INTERNER_SHARD_BITS;
const STACK_ID_LOCAL_MASK: u32 = (1u32 << STACK_ID_LOCAL_BITS) - 1;
const _: () = assert!(STACK_INTERNER_SHARDS.is_power_of_two());

impl StackId {
    #[inline]
    fn new(shard: usize, local_id: u32) -> Self {
        debug_assert!(shard < STACK_INTERNER_SHARDS);
        debug_assert!(local_id <= STACK_ID_LOCAL_MASK);
        Self(((shard as u32) << STACK_ID_LOCAL_BITS) | local_id)
    }

    #[inline]
    fn shard(self) -> usize {
        (self.0 >> STACK_ID_LOCAL_BITS) as usize
    }

    #[inline]
    fn local_index(self) -> usize {
        (self.0 & STACK_ID_LOCAL_MASK) as usize
    }

    #[inline]
    fn local_id(self) -> u32 {
        self.0 & STACK_ID_LOCAL_MASK
    }
}

/// Global stack-trace interner shared by every sampled allocation.
///
/// Each distinct live frame sequence is stored exactly once as an `Arc<[FramePtr]>`.
/// Repeat call sites increment a reference count without allocating; the last
/// free removes the content-keyed entry and recycles the id slot.
struct StackInternerShard {
    forward: HashMap<Arc<[FramePtr]>, StackId, FastBuildHasher>,
    entries: Vec<Option<StackEntry>>,
    free_ids: Vec<u32>,
}

struct StackEntry {
    frames: Arc<[FramePtr]>,
    refs: usize,
}

type RetiredStack = (Arc<[FramePtr]>, Arc<[FramePtr]>);

#[repr(align(64))]
struct InternerShard {
    mutex: Mutex<Option<StackInternerShard>>,
}

static STACK_INTERNER: [InternerShard; STACK_INTERNER_SHARDS] = [const {
    InternerShard {
        mutex: Mutex::new(None),
    }
}; STACK_INTERNER_SHARDS];

fn stack_interner_shard(frames: &[FramePtr]) -> usize {
    let mut hasher = <FastBuildHasher as std::hash::BuildHasher>::build_hasher(&FastBuildHasher);
    std::hash::Hash::hash(&frames, &mut hasher);
    (std::hash::Hasher::finish(&hasher) as usize) & (STACK_INTERNER_SHARDS - 1)
}

fn get_stack_interner(
    generation: Generation,
    shard: usize,
) -> Option<std::sync::MutexGuard<'static, Option<StackInternerShard>>> {
    let mut lock = STACK_INTERNER[shard]
        .mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Validate on both passes, including after the unlocked Arc allocation.
    if !generation.is_current() {
        return None;
    }
    if lock.is_none() {
        *lock = Some(StackInternerShard {
            forward: HashMap::with_hasher(FastBuildHasher),
            entries: Vec::new(),
            free_ids: Vec::new(),
        });
    }
    Some(lock)
}

pub(super) fn resolve_stack(id: StackId) -> Option<Arc<[FramePtr]>> {
    let guard = STACK_INTERNER[id.shard()]
        .mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.as_ref().and_then(|interner| interner.resolve(id))
}

/// The interner runs inside `on_alloc`/`on_free`, i.e. inside `GlobalAlloc`,
/// where an unwind is undefined behaviour: a broken interner invariant aborts
/// through the allocator's shared corruption sink instead of panicking.
#[cold]
#[inline(never)]
fn interner_invariant(msg: &str) -> ! {
    mnemosyne_core::abort::abort_on_corruption(msg)
}

/// The shard a `get_stack_interner` guard always holds.
#[inline]
fn initialized<'a>(
    guard: &'a mut std::sync::MutexGuard<'static, Option<StackInternerShard>>,
) -> &'a mut StackInternerShard {
    guard
        .as_mut()
        .unwrap_or_else(|| interner_invariant("stack interner shard must be initialized"))
}

/// Interns `frames`, returning its stable [`StackId`]. Allocates only on a
/// first-seen call site; repeat sites are a hash lookup with no allocation.
pub(super) fn intern_stack(generation: Generation, frames: &[FramePtr]) -> Option<StackId> {
    let shard = stack_interner_shard(frames);
    {
        let mut guard = STACK_INTERNER[shard]
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !generation.is_current() {
            return None;
        }
        if let Some(interner) = guard.as_mut()
            && let Some(&id) = interner.forward.get(frames)
        {
            return Some(interner.retain(id));
        }
    }

    let arc: Arc<[FramePtr]> = Arc::from(frames);
    let mut guard = get_stack_interner(generation, shard)?;
    let interner = initialized(&mut guard);
    if let Some(&id) = interner.forward.get(arc.as_ref()) {
        return Some(interner.retain(id));
    }
    let id = if let Some(local_id) = interner.free_ids.pop() {
        let id = StackId::new(shard, local_id);
        // A freed id always names an existing slot; a missing one means the
        // interner is corrupt, which aborts rather than panicking on the
        // allocation path.
        let Some(slot) = interner.entries.get_mut(local_id as usize) else {
            interner_invariant("stack interner free id has no slot")
        };
        *slot = Some(StackEntry {
            frames: Arc::clone(&arc),
            refs: 1,
        });
        id
    } else {
        let local_id = u32::try_from(interner.entries.len())
            .ok()
            .filter(|&id| id <= STACK_ID_LOCAL_MASK)
            .unwrap_or_else(|| {
                interner_invariant("stack interner shard id count exceeds its bit budget")
            });
        let id = StackId::new(shard, local_id);
        interner.entries.push(Some(StackEntry {
            frames: Arc::clone(&arc),
            refs: 1,
        }));
        id
    };
    interner.forward.insert(arc, id);
    Some(id)
}

pub(super) fn release_stack(generation: Generation, id: StackId) {
    let mut guard = STACK_INTERNER[id.shard()]
        .mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !generation.is_current() {
        return;
    }
    let retired = guard.as_mut().and_then(|interner| interner.release(id));
    drop(guard);
    // The entry and map key can hold the final two strong references. Their
    // backing allocation is released after the shard lock, so allocator work
    // cannot lengthen the interner's critical section or re-enter it.
    drop(retired);
}

pub(super) fn reset_stack_interner_state() {
    for shard in &STACK_INTERNER {
        let mut lock = shard
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let retired = lock.take();
        drop(lock);
        drop(retired);
    }
}

impl StackInternerShard {
    fn retain(&mut self, id: StackId) -> StackId {
        let entry = self
            .entries
            .get_mut(id.local_index())
            .and_then(Option::as_mut)
            .unwrap_or_else(|| {
                interner_invariant("stack interner forward map points at a dead entry")
            });
        entry.refs = entry
            .refs
            .checked_add(1)
            .unwrap_or_else(|| interner_invariant("stack interner reference count overflow"));
        id
    }

    fn resolve(&self, id: StackId) -> Option<Arc<[FramePtr]>> {
        self.entries
            .get(id.local_index())
            .and_then(Option::as_ref)
            .map(|entry| Arc::clone(&entry.frames))
    }

    fn release(&mut self, id: StackId) -> Option<RetiredStack> {
        let entry_slot = self.entries.get_mut(id.local_index())?;
        if entry_slot.as_ref()?.refs > 1 {
            entry_slot.as_mut()?.refs -= 1;
            return None;
        }

        let entry = entry_slot
            .take()
            .unwrap_or_else(|| interner_invariant("checked live stack entry vanished"));
        let (key, removed_id) = self
            .forward
            .remove_entry(entry.frames.as_ref())
            .unwrap_or_else(|| interner_invariant("live stack entry has no forward-map key"));
        if removed_id != id {
            interner_invariant("stack interner forward map points at a different id");
        }
        self.free_ids.push(id.local_id());
        Some((entry.frames, key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intern_stack(frames: &[FramePtr]) -> StackId {
        let generation = Generation::current().expect("no concurrent reset");
        super::intern_stack(generation, frames).expect("current stack")
    }

    fn release_stack(id: StackId) {
        super::release_stack(Generation::current().expect("no concurrent reset"), id);
    }

    fn frames_for_shards<const N: usize>() -> [(usize, [FramePtr; 2]); N] {
        let mut frames = [(usize::MAX, [FramePtr::NULL; 2]); N];
        let mut found = 0usize;
        for word in 1..16_384usize {
            // Synthetic frame values exercise shard diversity without relying
            // on a 64-bit virtual-address layout unavailable to wasm32.
            let stack = [
                FramePtr::from_test_addr(0x1000usize | word),
                FramePtr::from_test_addr(usize::MAX - 0x1000),
            ];
            let shard = stack_interner_shard(&stack);
            if frames[..found].iter().all(|(seen, _)| *seen != shard) {
                frames[found] = (shard, stack);
                found += 1;
                if found == N {
                    return frames;
                }
            }
        }
        panic!("invariant: deterministic stack hash did not cover {N} distinct shards");
    }

    fn distinct_frames_for_shard(shard: usize, excluded: &[FramePtr]) -> [FramePtr; 2] {
        for word in 1..16_384usize {
            let stack = [
                FramePtr::from_test_addr(0x0010_0000usize | word),
                FramePtr::from_test_addr(usize::MAX - 0x1000),
            ];
            if stack_interner_shard(&stack) == shard && stack.as_slice() != excluded {
                return stack;
            }
        }
        panic!("invariant: deterministic stack hash did not find a distinct same-shard stack");
    }

    #[test]
    fn reset_between_capture_and_publication_or_retirement() {
        use super::super::store::{active_sample_snapshot, insert_sample, remove_sample};
        use crate::Sample;
        use core::sync::atomic::Ordering;
        use mnemosyne_core::SampleWeight;

        const PTR: usize = 0x4080;
        let _lock = crate::tests::lock_profiler_state();
        crate::control::reset_profiler_state();
        let old = Generation::current().expect("no concurrent reset");
        let [(shard, before)] = frames_for_shards::<1>();
        let after = distinct_frames_for_shard(shard, &before);
        let sample = |stack| Sample {
            size: SampleWeight::new(64),
            stack,
        };

        // Suspend one capture, a removed sample and a displaced sample
        // between their real shard operations. All own the same old ID.
        let pending = sample(intern_stack(&before));
        insert_sample(old, PTR, sample(intern_stack(&before)));
        let displaced = insert_sample(old, PTR, sample(intern_stack(&before)))
            .expect("replacement must return its predecessor");
        let freed = remove_sample(old, PTR).expect("live sample");

        // Join fixes the interleaving without scheduler assumptions or sleeps.
        let new_id = std::thread::spawn(move || {
            crate::control::reset_profiler_state();
            let current = Generation::current().expect("no concurrent reset");
            let id = intern_stack(&after);
            insert_sample(current, PTR, sample(id));
            id
        })
        .join()
        .expect("reset worker");
        assert_eq!(pending.stack, new_id);
        assert_ne!(before, after);
        assert!(super::intern_stack(old, &after).is_none());
        assert!(insert_sample(old, PTR, pending).is_none());
        assert!(insert_sample(old, PTR + 64, pending).is_none());
        assert!(remove_sample(old, PTR).is_none());
        super::release_stack(old, displaced.stack);
        super::release_stack(old, freed.stack);

        let live = active_sample_snapshot();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].ptr, PTR);
        assert_eq!(live[0].stack.as_ref(), &after);
        assert!(!crate::has_free_work(PTR + 64));
        let current = Generation::current().expect("no concurrent reset");
        let last = remove_sample(current, PTR).expect("new sample");
        super::release_stack(current, last.stack);
        assert!(resolve_stack(new_id).is_none());
        assert_eq!(crate::control::FREE_WORK_STATE.0.load(Ordering::Acquire), 0);
        crate::control::reset_profiler_state();
    }

    #[test]
    fn frame_ptr_slice_hash_matches_usize_slice() {
        use core::hash::BuildHasher;
        let addrs = [0x1000_usize, 0x2000_usize, 0x3000_usize];
        let frames = addrs.map(FramePtr::from_test_addr);
        for len in 0..=addrs.len() {
            assert_eq!(
                FastBuildHasher.hash_one(&frames[..len]),
                FastBuildHasher.hash_one(&addrs[..len]),
                "FramePtr slice hashing must remain identical to usize slice hashing (len={len})"
            );
        }
    }

    #[test]
    fn stack_interner_hash_covers_all_shards() {
        let frames = frames_for_shards::<STACK_INTERNER_SHARDS>();
        let mut seen = [false; STACK_INTERNER_SHARDS];
        for (shard, stack) in frames {
            assert_eq!(
                stack_interner_shard(&stack),
                shard,
                "fixture must route to its recorded shard"
            );
            seen[shard] = true;
        }
        assert!(
            seen.into_iter().all(|covered| covered),
            "deterministic stack fixtures must cover every interner shard"
        );
    }

    #[test]
    fn stack_interner_encodes_shard_and_local_id() {
        let _guard = crate::tests::lock_profiler_state();
        crate::control::reset_profiler_state();

        let [(first_shard, first_stack), (second_shard, second_stack)] = frames_for_shards::<2>();
        let first = intern_stack(&first_stack);
        let second = intern_stack(&second_stack);

        assert_eq!(first.shard(), first_shard);
        assert_eq!(second.shard(), second_shard);
        assert_eq!(first.local_id(), 0);
        assert_eq!(second.local_id(), 0);
        assert_ne!(
            first, second,
            "equal local ids in distinct shards must still form distinct StackIds"
        );

        release_stack(first);
        release_stack(second);
        crate::control::reset_profiler_state();
    }

    #[test]
    fn stack_interner_reuses_ids_and_releases_last_reference() {
        let _guard = crate::tests::lock_profiler_state();
        crate::control::reset_profiler_state();

        let sample_frames = [
            FramePtr::from_test_addr(1),
            FramePtr::from_test_addr(2),
            FramePtr::from_test_addr(3),
        ];
        let first = intern_stack(&sample_frames);
        let repeat = intern_stack(&sample_frames);
        assert_eq!(first, repeat);

        {
            let guard = STACK_INTERNER[first.shard()]
                .mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let interner = guard.as_ref().expect("stack interner must be initialized");
            let entry = interner.entries[first.local_index()]
                .as_ref()
                .expect("interned stack id must point to a live entry");
            assert_eq!(entry.refs, 2);
            assert_eq!(interner.forward.len(), 1);
        }

        release_stack(first);
        {
            let guard = STACK_INTERNER[first.shard()]
                .mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let interner = guard
                .as_ref()
                .expect("stack interner must stay initialized");
            let entry = interner.entries[first.local_index()]
                .as_ref()
                .expect("one remaining reference must keep the entry live");
            assert_eq!(entry.refs, 1);
            assert_eq!(interner.forward.len(), 1);
        }

        release_stack(repeat);
        {
            let guard = STACK_INTERNER[first.shard()]
                .mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let interner = guard
                .as_ref()
                .expect("stack interner must stay initialized");
            assert!(interner.entries[first.local_index()].is_none());
            assert!(interner.forward.is_empty());
            assert_eq!(interner.free_ids.as_slice(), &[first.local_id()]);
        }

        let same_shard = distinct_frames_for_shard(first.shard(), &sample_frames);
        let reused = intern_stack(&same_shard);
        assert_eq!(
            reused, first,
            "released same-shard stack ids should be recycled instead of growing the table"
        );

        crate::control::reset_profiler_state();
    }

    #[test]
    fn stack_interner_interns_distinct_shards_concurrently() {
        let _guard = crate::tests::lock_profiler_state();
        crate::control::reset_profiler_state();

        let frames = frames_for_shards::<STACK_INTERNER_SHARDS>();
        let barrier = Arc::new(std::sync::Barrier::new(STACK_INTERNER_SHARDS));
        let mut workers = Vec::with_capacity(STACK_INTERNER_SHARDS);
        for (expected_shard, stack) in frames {
            let barrier = Arc::clone(&barrier);
            workers.push(std::thread::spawn(move || {
                barrier.wait();
                let id = intern_stack(&stack);
                assert_eq!(id.shard(), expected_shard);
                id
            }));
        }

        let ids: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().expect("interner worker must not panic"))
            .collect();
        assert_eq!(ids.len(), STACK_INTERNER_SHARDS);
        for id in &ids {
            let guard = STACK_INTERNER[id.shard()]
                .mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let interner = guard.as_ref().expect("stack interner must be initialized");
            let entry = interner.entries[id.local_index()]
                .as_ref()
                .expect("worker interned stack id must point to a live entry");
            assert_eq!(entry.refs, 1);
        }
        for id in ids {
            release_stack(id);
        }

        crate::control::reset_profiler_state();
    }
}
