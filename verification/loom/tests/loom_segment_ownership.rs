//! Loom models for `SegmentOwnership`, the segment's owner identity pair.
//!
//! A segment carries who owns it and which allocator cache its frees route to.
//! The two are only meaningful together: a thread that observes an owner and
//! then reads an allocator belonging to the *previous* owner has read a torn
//! identity, and will hand a freed block to a cache that does not own the
//! segment. The pair is published under `Release` and observed under `Acquire`
//! precisely so that cannot happen.
//!
//! Unlike the free-list models, these drive the shipped type directly rather
//! than a reduction of it — `SegmentOwnership` was split out of `Segment` for
//! exactly this reason. A model cannot build a whole `Segment`, whose
//! `[Page; PAGES_PER_SEGMENT]` would create one instrumented atomic per page,
//! but it can build the pair.
//!
//! Run with:
//!
//! ```text
//! cargo test --locked --manifest-path verification/loom/Cargo.toml --release --test loom_segment_ownership
//! ```
//!

use loom::sync::Arc;
use mnemosyne_core::types::{SegmentOwner, SegmentOwnership};

/// Stand-in allocator-cache addresses. Their values are irrelevant; only the
/// pairing with an owner matters.
const ALLOC_A: usize = 0x1000;
const ALLOC_B: usize = 0x2000;

fn alloc_ptr(addr: usize) -> *mut core::ffi::c_void {
    addr as *mut core::ffi::c_void
}

fn owner_for(addr: usize) -> SegmentOwner {
    SegmentOwner::from_ptr(alloc_ptr(addr))
}

/// Publishing an owner publishes everything that owner wrote first.
///
/// This is the edge the protocol actually rests on. A segment is initialized —
/// pages, keys, free-list state — and *then* its owner is published under
/// `Release`. Any thread that observes that owner under `Acquire` must see the
/// initialization, or it would operate on a half-built segment.
///
/// Modelled the way the code does it: a payload written before `set_owner`,
/// and a reader that only touches the payload once it has seen the owner.
#[test]
fn observing_an_owner_implies_seeing_what_it_published_first() {
    loom::model(|| {
        // Stands in for the segment state a claim publishes: page metadata,
        // key schedule, free-list heads.
        let contents = Arc::new(loom::cell::UnsafeCell::new(0usize));
        let pair = Arc::new(SegmentOwnership::unowned());

        let claimer = {
            let (pair, contents) = (Arc::clone(&pair), Arc::clone(&contents));
            loom::thread::spawn(move || {
                contents.with_mut(|c| unsafe { *c = 0xABCD });
                pair.set_owner(owner_for(ALLOC_A));
            })
        };

        let reader = {
            let (pair, contents) = (Arc::clone(&pair), Arc::clone(&contents));
            loom::thread::spawn(move || {
                if pair.owner().matches(alloc_ptr(ALLOC_A)) {
                    let seen = contents.with(|c| unsafe { *c });
                    assert_eq!(
                        seen, 0xABCD,
                        "observed the owner but not the state it published                          before claiming: the Release/Acquire edge is not holding"
                    );
                }
            })
        };

        claimer.join().expect("claimer panicked");
        reader.join().expect("reader panicked");
    });
}

/// Orphaning publishes the teardown that preceded it.
///
/// The mirror of the claim edge. A thread that observes `NONE` must see the
/// writes the departing owner made before releasing the segment, since the next
/// claimant reads them.
#[test]
fn observing_an_orphan_implies_seeing_the_teardown() {
    loom::model(|| {
        let contents = Arc::new(loom::cell::UnsafeCell::new(0usize));
        let pair = Arc::new(SegmentOwnership::unowned());
        pair.set_owner(owner_for(ALLOC_A));
        pair.set_allocator(alloc_ptr(ALLOC_A));

        let orphaner = {
            let (pair, contents) = (Arc::clone(&pair), Arc::clone(&contents));
            loom::thread::spawn(move || {
                contents.with_mut(|c| unsafe { *c = 0xDEAD });
                pair.set_owner(SegmentOwner::NONE);
            })
        };

        let reader = {
            let (pair, contents) = (Arc::clone(&pair), Arc::clone(&contents));
            loom::thread::spawn(move || {
                if pair.owner() == SegmentOwner::NONE {
                    let seen = contents.with(|c| unsafe { *c });
                    assert_eq!(
                        seen, 0xDEAD,
                        "observed the segment as unowned without seeing the                          teardown that released it"
                    );
                }
            })
        };

        orphaner.join().expect("orphaner panicked");
        reader.join().expect("reader panicked");
    });
}

/// The pair settles consistently once both writers are done.
///
/// The owner and the allocator are two stores, so a reader *between* them sees
/// a mixed pair — that is inherent to updating two locations, and no ordering
/// fixes it. The free path is unharmed because it only reads the allocator
/// after matching the owner against its own token, and a thread that matches is
/// the one that wrote both. What must hold is that the pair converges: once the
/// claim completes, owner and allocator agree.
#[test]
fn the_pair_agrees_once_a_claim_completes() {
    loom::model(|| {
        let pair = Arc::new(SegmentOwnership::unowned());

        let claimer = {
            let pair = Arc::clone(&pair);
            loom::thread::spawn(move || {
                pair.set_owner(owner_for(ALLOC_B));
                pair.set_allocator(alloc_ptr(ALLOC_B));
            })
        };
        // A concurrent observer, so the claim is genuinely raced rather than
        // running alone.
        let observer = {
            let pair = Arc::clone(&pair);
            loom::thread::spawn(move || {
                let _ = pair.owner();
                let _ = pair.allocator();
            })
        };

        claimer.join().expect("claimer panicked");
        observer.join().expect("observer panicked");

        assert!(pair.owner().matches(alloc_ptr(ALLOC_B)));
        assert_eq!(pair.allocator() as usize, ALLOC_B);
    });
}

/// Whatever a reader observes is a state the protocol actually published.
///
/// Neither an owner nor an allocator may appear from nowhere: the only values
/// either side can hold are the ones written by the two writers plus the
/// initial state. This is the invariant that a mis-typed or mis-ordered store
/// breaks first, and it holds regardless of which interleaving loom picks.
#[test]
fn observed_values_are_always_ones_that_were_published() {
    loom::model(|| {
        let pair = Arc::new(SegmentOwnership::unowned());

        let writer = {
            let pair = Arc::clone(&pair);
            loom::thread::spawn(move || {
                pair.set_owner(owner_for(ALLOC_A));
                pair.set_allocator(alloc_ptr(ALLOC_A));
            })
        };

        let reader = {
            let pair = Arc::clone(&pair);
            loom::thread::spawn(move || (pair.owner(), pair.allocator() as usize))
        };

        writer.join().expect("writer panicked");
        let (owner, allocator) = reader.join().expect("reader panicked");

        assert!(
            owner.matches(alloc_ptr(ALLOC_A)) || owner == SegmentOwner::NONE,
            "observed an owner that was never published"
        );
        assert!(
            allocator == ALLOC_A || allocator == 0,
            "observed an allocator that was never published"
        );
    });
}

/// Faithful reduction of `Segment::mark_remote_free_page` /
/// `take_remote_free_page` / `remote_free_pages_mask`.
///
/// `RemoteWakeLine` is `pub(super)` inside `Segment`, and as noted at the top
/// of this file a loom model cannot construct a whole `Segment` because its
/// `[Page; PAGES_PER_SEGMENT]` embeds one instrumented atomic per page. This
/// model preserves the exact `loom_shim::AtomicU64` operations, bounds guard,
/// and `Release`/`Acquire`/`Relaxed` orderings used by `segment::access`.
struct RemoteFreePagesProtocol(mnemosyne_core::loom_shim::AtomicU64);

impl RemoteFreePagesProtocol {
    fn new() -> Self {
        Self(mnemosyne_core::loom_shim::AtomicU64::new(0))
    }

    fn mark(&self, page_index: usize) -> bool {
        if page_index >= mnemosyne_core::constants::PAGES_PER_SEGMENT {
            return false;
        }
        let bit = 1_u64 << page_index;
        self.0
            .fetch_or(bit, mnemosyne_core::loom_shim::Ordering::Release)
            & bit
            == 0
    }

    fn take(&self, page_index: usize) -> bool {
        if page_index >= mnemosyne_core::constants::PAGES_PER_SEGMENT {
            return false;
        }
        let bit = 1_u64 << page_index;
        self.0
            .fetch_and(!bit, mnemosyne_core::loom_shim::Ordering::Acquire)
            & bit
            != 0
    }

    fn mask(&self) -> u64 {
        self.0.load(mnemosyne_core::loom_shim::Ordering::Relaxed)
    }
}

/// Concurrent `mark_remote_free_page` calls on distinct pages racing
/// `take_remote_free_page` lose zero page bits and carry the `Release`/`Acquire`
/// publication edge.
#[test]
fn concurrent_remote_free_page_marks_and_take_lose_zero_bits() {
    loom::model(|| {
        let wake = Arc::new(RemoteFreePagesProtocol::new());
        let payload_a = Arc::new(loom::cell::UnsafeCell::new(0_usize));
        let payload_b = Arc::new(loom::cell::UnsafeCell::new(0_usize));

        let marker_a = {
            let (wake, payload_a) = (Arc::clone(&wake), Arc::clone(&payload_a));
            loom::thread::spawn(move || {
                // SAFETY: `payload_a` is written solely here before `mark(1)`
                // publishes it under `Release`.
                payload_a.with_mut(|p| unsafe { *p = 0xAA });
                wake.mark(1)
            })
        };
        let marker_b = {
            let (wake, payload_b) = (Arc::clone(&wake), Arc::clone(&payload_b));
            loom::thread::spawn(move || {
                // SAFETY: `payload_b` is written solely here before `mark(2)`
                // publishes it under `Release`.
                payload_b.with_mut(|p| unsafe { *p = 0xBB });
                wake.mark(2)
            })
        };
        let taker_a = {
            let (wake, payload_a) = (Arc::clone(&wake), Arc::clone(&payload_a));
            loom::thread::spawn(move || {
                let took = wake.take(1);
                if took {
                    // SAFETY: `take(1)` acquired `marker_a`'s `Release` write.
                    let seen = payload_a.with(|p| unsafe { *p });
                    assert_eq!(seen, 0xAA, "take(1) observed bit without published payload");
                }
                took
            })
        };

        assert!(marker_a.join().expect("marker_a panicked"));
        assert!(marker_b.join().expect("marker_b panicked"));
        let took_a_concurrent = taker_a.join().expect("taker_a panicked");
        let took_a_after = wake.take(1);

        assert_ne!(
            took_a_concurrent, took_a_after,
            "page 1 bit must be observed exactly once"
        );
        assert!(wake.take(2), "concurrent mark on page 2 must not be lost");
        // SAFETY: all spawned threads have joined.
        assert_eq!(payload_b.with(|p| unsafe { *p }), 0xBB);
        assert_eq!(wake.mask(), 0, "all remote-free bits must be drained");
    });
}

/// Two threads racing to mark the same page observe exactly one `0 -> 1` edge.
#[test]
fn concurrent_remote_free_page_marks_on_same_page_have_single_edge_winner() {
    loom::model(|| {
        let wake = Arc::new(RemoteFreePagesProtocol::new());

        let first = {
            let wake = Arc::clone(&wake);
            loom::thread::spawn(move || wake.mark(3))
        };
        let second = {
            let wake = Arc::clone(&wake);
            loom::thread::spawn(move || wake.mark(3))
        };

        let first_won = first.join().expect("first marker panicked");
        let second_won = second.join().expect("second marker panicked");
        assert_ne!(first_won, second_won, "exactly one rising edge must win");
        assert!(wake.take(3));
        assert_eq!(wake.mask(), 0);
    });
}

/// Faithful 2-word reduction combining `AtomicFreeList`'s head CAS protocol
/// with `RemoteFreePagesProtocol`'s segment wake bit.
///
/// Mirrors the exact sequence executed by remote frees (`push` returning
/// `was_empty`, then conditional `mark`) and the owning allocator (`mask` check
/// -> `take` before `pop_all`).
struct CombinedWakeQueue {
    head: mnemosyne_core::loom_shim::AtomicUsize,
    wake: RemoteFreePagesProtocol,
}

impl CombinedWakeQueue {
    const PTR_BITS: u32 = 48;
    const PTR_MASK: usize = (1_usize << Self::PTR_BITS) - 1;
    const COUNT_WRAP_MASK: usize = (1_usize << (usize::BITS - Self::PTR_BITS)) - 1;

    fn new() -> Self {
        Self {
            head: mnemosyne_core::loom_shim::AtomicUsize::new(0),
            wake: RemoteFreePagesProtocol::new(),
        }
    }

    /// Mirrors `push_located_returning_was_empty` followed by conditional
    /// `Segment::mark_remote_free_page`.
    fn push_and_signal(&self, token: usize, page_index: usize) {
        use mnemosyne_core::loom_shim::Ordering;
        let mut current = self.head.load(Ordering::Relaxed);
        let was_empty = loop {
            let empty = (current & Self::PTR_MASK) == 0;
            let next_count = ((current >> Self::PTR_BITS) + 1) & Self::COUNT_WRAP_MASK;
            let next_val = (next_count << Self::PTR_BITS) | token;
            match self.head.compare_exchange_weak(
                current,
                next_val,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => break empty,
                Err(actual) => current = actual,
            }
        };
        if was_empty {
            let _ = self.wake.mark(page_index);
        }
    }

    /// Mirrors `Page::reclaim_thread_free_in_segment`: check wake bit, clear
    /// before `pop_all`, and return the drained count.
    fn drain_if_signaled(&self, page_index: usize) -> usize {
        use mnemosyne_core::loom_shim::Ordering;
        let bit = 1_u64 << page_index;
        if (self.wake.mask() & bit) == 0 {
            return 0;
        }
        let _ = self.wake.take(page_index);
        let val = self.head.swap(0, Ordering::Acquire);
        val >> Self::PTR_BITS
    }

    fn is_empty(&self) -> bool {
        use mnemosyne_core::loom_shim::Ordering;
        (self.head.load(Ordering::Relaxed) & Self::PTR_MASK) == 0
    }
}

/// Exhaustively verifies the 2-word `(thread_free, remote_free_pages)` wake
/// protocol has zero lost wakes and zero lost blocks under two concurrent
/// remote frees racing with an owner reclaim pass.
#[test]
fn combined_free_list_and_wake_bit_lose_zero_wakes_or_blocks() {
    const PAGE_IDX: usize = 1;
    loom::model(|| {
        let queue = Arc::new(CombinedWakeQueue::new());

        let remote_a = {
            let queue = Arc::clone(&queue);
            loom::thread::spawn(move || queue.push_and_signal(0x1000, PAGE_IDX))
        };
        let remote_b = {
            let queue = Arc::clone(&queue);
            loom::thread::spawn(move || queue.push_and_signal(0x2000, PAGE_IDX))
        };
        let owner = {
            let queue = Arc::clone(&queue);
            loom::thread::spawn(move || queue.drain_if_signaled(PAGE_IDX))
        };

        remote_a.join().expect("remote_a panicked");
        remote_b.join().expect("remote_b panicked");
        let drained_concurrent = owner.join().expect("owner panicked");
        let drained_followup = queue.drain_if_signaled(PAGE_IDX);

        assert_eq!(
            drained_concurrent + drained_followup,
            2,
            "lost wake or block across combined (thread_free, remote_free_pages) protocol"
        );
        assert!(
            queue.is_empty(),
            "queue must be empty after wake-driven drains"
        );
        assert_eq!(queue.wake.mask(), 0, "wake bit must be cleared");
    });
}
