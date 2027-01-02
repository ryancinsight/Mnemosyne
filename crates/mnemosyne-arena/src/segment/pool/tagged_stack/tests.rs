//! Tests for [`super::TaggedSegmentStack`]: LIFO order, chain splicing,
//! concurrent conservation, and lock-free `try_push` behaviour.

use super::*;
use themis::NumaNodeId;

/// Allocates a boxed `Segment` through the production initializer.
///
/// Boxing a zeroed value and filling a few fields by struct literal was the
/// previous form; it bypassed `Segment::initialize`, so the page array and key
/// schedule stayed zeroed, and `..zeroed()` silently absorbed every field added
/// later. Running the real initializer costs one loop over the page array in a
/// test and yields a segment whose invariants actually hold.
fn boxed(raw: usize) -> *mut Segment {
    // SAFETY: `Segment` is pointers, integers, bools and arrays of the same, so
    // an all-zero bit pattern is a valid starting value for the initializer to
    // overwrite.
    let segment: *mut Segment = Box::into_raw(Box::new(unsafe { core::mem::zeroed() }));
    // SAFETY: `segment` is the live, uniquely-owned Box allocation just created,
    // and `Segment` requires only that the target be valid for writes here — the
    // pool tests never depend on `SEGMENT_ALIGN` addressing.
    unsafe {
        Segment::initialize(
            segment,
            segment.cast::<u8>().map_addr(|_| raw),
            NumaNodeId::ZERO,
        );
    }
    segment
}

#[test]
fn push_pop_is_lifo_and_tracks_count() {
    let stack = TaggedSegmentStack::new();
    assert_eq!(stack.len(), 0);
    assert_eq!(stack.pop(), core::ptr::null_mut());

    let a = boxed(0x1000);
    let b = boxed(0x2000);
    let c = boxed(0x3000);
    unsafe {
        stack.push(a);
        stack.push(b);
        stack.push(c);
    }
    assert_eq!(stack.len(), 3);
    // LIFO order, count decrements, links cleared.
    for expected in [c, b, a] {
        let popped = stack.pop();
        assert_eq!(popped, expected);
        unsafe {
            assert_eq!(
                (*popped)
                    .next_free_segment
                    .load(core::sync::atomic::Ordering::Relaxed),
                core::ptr::null_mut()
            );
        }
    }
    assert_eq!(stack.len(), 0);
    assert_eq!(stack.pop(), core::ptr::null_mut());

    for p in [a, b, c] {
        unsafe {
            let _ = Box::from_raw(p);
        }
    }
}

#[test]
fn push_chain_splices_in_order_and_interleaves_with_push_pop() {
    let stack = TaggedSegmentStack::new();
    let below = boxed(0x0500);
    unsafe { stack.push(below) };

    // Build a private chain a -> b -> c and splice it in one CAS.
    let a = boxed(0x1000);
    let b = boxed(0x2000);
    let c = boxed(0x3000);
    unsafe {
        (*a).next_free_segment
            .store(b, core::sync::atomic::Ordering::Relaxed);
        (*b).next_free_segment
            .store(c, core::sync::atomic::Ordering::Relaxed);
        stack.push_chain(a, c, 3);
    }
    assert_eq!(stack.len(), 4);
    // Link integrity: chain order preserved, tail linked to the prior head.
    unsafe {
        assert_eq!(
            (*a).next_free_segment
                .load(core::sync::atomic::Ordering::Relaxed),
            b
        );
        assert_eq!(
            (*b).next_free_segment
                .load(core::sync::atomic::Ordering::Relaxed),
            c
        );
        assert_eq!(
            (*c).next_free_segment
                .load(core::sync::atomic::Ordering::Relaxed),
            below
        );
    }

    // Interleave a plain push: it lands above the spliced chain.
    let d = boxed(0x4000);
    unsafe { stack.push(d) };
    assert_eq!(stack.len(), 5);

    // Pop order: d, then the chain head -> tail, then the pre-existing node.
    for expected in [d, a, b, c, below] {
        let popped = stack.pop();
        assert_eq!(popped, expected);
        unsafe {
            assert_eq!(
                (*popped)
                    .next_free_segment
                    .load(core::sync::atomic::Ordering::Relaxed),
                core::ptr::null_mut()
            );
        }
    }
    assert_eq!(stack.len(), 0);
    assert_eq!(stack.pop(), core::ptr::null_mut());

    for p in [a, b, c, d, below] {
        unsafe {
            let _ = Box::from_raw(p);
        }
    }
}

#[test]
fn take_all_detaches_chain_and_count() {
    let stack = TaggedSegmentStack::new();
    let nodes: Vec<*mut Segment> = (0..6).map(|i| boxed(0x1000 * (i + 1))).collect();
    for &n in &nodes {
        unsafe { stack.push(n) };
    }
    assert_eq!(stack.len(), nodes.len());

    let (mut head, count) = stack.take_all();
    assert_eq!(count, nodes.len());
    assert_eq!(stack.len(), 0);
    let mut seen = 0usize;
    while !head.is_null() {
        seen += 1;
        head = unsafe {
            (*head)
                .next_free_segment
                .load(core::sync::atomic::Ordering::Relaxed)
        };
    }
    assert_eq!(seen, nodes.len());

    for n in nodes {
        unsafe {
            let _ = Box::from_raw(n);
        }
    }
}

/// Pop/push pairs each worker of
/// [`concurrent_push_pop_conserves_every_segment`] performs.
///
/// Native runs use the full 20,000-pair stress. Miri interprets every
/// operation, so its cost is linear in total pairs: 5.5 to 6.3 ms per pair at
/// 4 workers across 2,000 to 80,000 total pairs, and 4.4 to 4.7 ms at 1 or 2
/// workers. Contention adds a bounded factor of about 1.3 and the cost never
/// grows faster than the work, so this is interpretation cost, not a livelock.
/// The native size takes 474 s there, past the 300 s slow mark and within 1.3x
/// of the 600 s termination bound.
///
/// What the test must prove is conservation under contention, and under Miri
/// that needs enough preemptions inside critical sections, not volume. At 250
/// pairs and 4 workers the run takes 2,012 lock acquisitions, about 45% of
/// which found the lock held (850 to 947 over seeds 0 to 3). A stack with the
/// lock and the head tag removed fails the conservation assertion on 12 of 12
/// seeds at 100 pairs, but on 1 of 12 at 5 pairs. At 250 pairs it fails a
/// conservation assertion on every one of `k = 299` seeds (`-Zmiri-seed=0` to
/// `298`; 297 lose a segment, 2 drain one twice), so
/// with confidence `1 - α = 0.95` the chance that one Miri seed misses that
/// mutant is below `1 - α^(1/k) ≈ 0.010` (MN-MIRI-STRESS-BOUND). Four workers
/// stay: two detect it on 9 of 12 seeds at 250. Exhaustive interleavings are
/// `verification/loom/tests/loom_tagged_stack.rs`'s job, not this test's.
const STRESS_PAIRS_PER_WORKER: usize = if cfg!(miri) { 250 } else { 20_000 };

#[test]
fn concurrent_push_pop_conserves_every_segment() {
    use std::collections::HashSet;
    use std::sync::{Arc, Barrier};
    use std::thread;

    const THREADS: usize = 4;
    const NODES: usize = 12;

    let stack = Arc::new(TaggedSegmentStack::new());
    let originals: Vec<*mut Segment> = (0..NODES).map(|i| boxed(0x1_0000 + i * 0x100)).collect();
    for &n in &originals {
        unsafe { stack.push(n) };
    }

    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::new();
    for _ in 0..THREADS {
        let stack = Arc::clone(&stack);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            for _ in 0..STRESS_PAIRS_PER_WORKER {
                let p = stack.pop();
                if !p.is_null() {
                    unsafe { stack.push(p) };
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("worker panicked");
    }

    // Conservation invariant: every original segment is recovered exactly
    // once (no loss, no duplicate/cycle) after the contention.
    let mut drained: HashSet<*mut Segment> = HashSet::new();
    let mut p = stack.pop();
    while !p.is_null() {
        assert!(drained.insert(p), "segment {p:?} drained twice");
        p = stack.pop();
    }
    assert_eq!(
        drained.len(),
        NODES,
        "lost or leaked a segment under contention"
    );
    for n in &originals {
        assert!(drained.contains(n), "original {n:?} not recovered");
    }

    for n in originals {
        unsafe {
            let _ = Box::from_raw(n);
        }
    }
}

/// Lock-free pushes must succeed immediately even while `reclaim_lock` or a
/// reader epoch pin is held.
#[test]
fn try_push_succeeds_while_reclaim_lock_and_reader_pin_are_held() {
    let stack = TaggedSegmentStack::new();
    let resident = boxed(0x1000);
    let offered = boxed(0x2000);
    unsafe { stack.push(resident) };

    let held = stack.reclaim_lock.lock();
    let pin = stack.pin_reader();
    assert!(
        unsafe { stack.try_push(offered) },
        "lock-free push must succeed while reclaim_lock and a reader pin are held"
    );
    assert_eq!(stack.len(), 2);
    drop(pin);
    drop(held);

    assert_eq!(stack.pop(), offered);
    assert_eq!(stack.pop(), resident);

    for p in [resident, offered] {
        unsafe {
            let _ = Box::from_raw(p);
        }
    }
}

/// Lock-free chain push splices in order even while `reclaim_lock` and a
/// reader epoch pin are held.
#[test]
fn try_push_chain_succeeds_while_reclaim_lock_and_reader_pin_are_held() {
    let stack = TaggedSegmentStack::new();
    let below = boxed(0x0500);
    unsafe { stack.push(below) };

    let a = boxed(0x1000);
    let b = boxed(0x2000);
    let c = boxed(0x3000);
    unsafe {
        (*a).next_free_segment
            .store(b, core::sync::atomic::Ordering::Relaxed);
        (*b).next_free_segment
            .store(c, core::sync::atomic::Ordering::Relaxed);
    }

    let held = stack.reclaim_lock.lock();
    let pin = stack.pin_reader();
    assert!(
        unsafe { stack.try_push_chain(a, c, 3) },
        "lock-free chain push must succeed while reclaim_lock and a reader pin are held"
    );
    assert_eq!(stack.len(), 4);
    drop(pin);
    drop(held);

    for expected in [a, b, c, below] {
        let popped = stack.pop();
        assert_eq!(popped, expected);
        unsafe {
            assert_eq!(
                (*popped)
                    .next_free_segment
                    .load(core::sync::atomic::Ordering::Relaxed),
                core::ptr::null_mut()
            );
        }
    }
    assert_eq!(stack.len(), 0);

    for p in [a, b, c, below] {
        unsafe {
            let _ = Box::from_raw(p);
        }
    }
}

#[test]
fn detach_waits_for_active_head_observer() {
    use core::sync::atomic::AtomicPtr;
    use std::sync::{Arc, Barrier, mpsc};
    use std::thread;

    let stack = Arc::new(TaggedSegmentStack::new());
    let bottom = boxed(0x1000);
    let top = boxed(0x2000);
    unsafe {
        stack.push(bottom);
        stack.push(top);
    }

    // Model a pop that holds a 2-epoch reader pin while reading
    // `next_free_segment`. A concurrent `take_all` must wait until the pin
    // drops before returning the detached chain for unmapping.
    let observer = stack.pin_reader();
    let rendezvous = Arc::new(Barrier::new(2));
    let detached_head = Arc::new(AtomicPtr::new(core::ptr::null_mut()));
    let (result_tx, result_rx) = mpsc::channel();
    let worker_stack = Arc::clone(&stack);
    let worker_rendezvous = Arc::clone(&rendezvous);
    let worker_head = Arc::clone(&detached_head);
    let worker = thread::spawn(move || {
        worker_rendezvous.wait();
        let (head, count) = worker_stack.take_all();
        worker_head.store(head, Ordering::Relaxed);
        result_tx.send(count).expect("result receiver remains live");
    });

    rendezvous.wait();
    assert_eq!(
        result_rx.try_recv(),
        Err(mpsc::TryRecvError::Empty),
        "detach returned while a head observer still held a reader pin"
    );
    assert_eq!(stack.len(), 2);
    drop(observer);

    let count = result_rx.recv().expect("detach result is produced");
    worker.join().expect("detach worker did not panic");
    let head = detached_head.load(Ordering::Relaxed);
    assert_eq!(head, top);
    assert_eq!(count, 2);
    assert_eq!(stack.len(), 0);
    unsafe {
        assert_eq!(
            (*head)
                .next_free_segment
                .load(core::sync::atomic::Ordering::Relaxed),
            bottom
        );
        assert_eq!(
            (*bottom)
                .next_free_segment
                .load(core::sync::atomic::Ordering::Relaxed),
            core::ptr::null_mut()
        );
        let _ = Box::from_raw(top);
        let _ = Box::from_raw(bottom);
    }
}

#[test]
fn reset_for_fork_child_recomputes_skewed_count_and_bytes() {
    let stack = TaggedSegmentStack::new();
    let a = boxed(0x1000);
    let b = boxed(0x2000);
    // SAFETY: exclusively owned test segments.
    unsafe {
        (*a).huge_mapping_bytes = mnemosyne_core::HugeMappingBytes::new(0x40_0000);
        (*b).huge_mapping_bytes = mnemosyne_core::HugeMappingBytes::new(0x80_0000);
        stack.push_with_bytes_and(a, 0x40_0000, || {});
        stack.push_with_bytes_and(b, 0x80_0000, || {});
    }
    // Simulate a parent forked mid-push/pop leaving skewed counters and a held lock.
    stack.state.count.store(99, Ordering::SeqCst);
    stack.state.bytes.store(0xFFFF_0000, Ordering::SeqCst);
    stack.lock_for_fork();

    // SAFETY: single-threaded test simulates the atfork child handler.
    let (count, bytes) = unsafe { stack.reset_for_fork_child::<true>() };
    assert_eq!(count, 2);
    assert_eq!(bytes, 0xC0_0000);
    assert_eq!(stack.len(), 2);
    assert_eq!(stack.bytes(), 0xC0_0000);

    assert_eq!(stack.pop_with_bytes_and(|| {}), b);
    assert_eq!(stack.pop_with_bytes_and(|| {}), a);
    assert_eq!(stack.len(), 0);
    assert_eq!(stack.bytes(), 0);
    // SAFETY: drained nodes are exclusively owned again.
    unsafe {
        let _ = Box::from_raw(a);
        let _ = Box::from_raw(b);
    }
}
