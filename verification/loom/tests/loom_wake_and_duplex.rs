//! Loom models for `ShardWakeMask`, `CachedSpscSignalRing`, and
//! `DuplexSignalPair`.
//!
//! These models drive the shipped types directly via `loom_shim` atomics so
//! every ordering and mask manipulation checked here is the exact production
//! code.
//!
//! Run with:
//!
//! ```text
//! cargo test --locked --manifest-path verification/loom/Cargo.toml --release --test loom_wake_and_duplex
//! ```

use loom::{sync::Arc, thread};
use mnemosyne_core::route::SizeClass;
use mnemosyne_core::sync::{CachedSpscSignalRing, DuplexSignalPair, ShardWakeMask, WakeEvent};

fn class(index: usize) -> SizeClass {
    SizeClass::from_index(index).expect("size class index in range")
}

/// Concurrent class and event signals racing `take_events` and `take_all` must
/// never lose a wake bit or observe a bit more than once.
#[test]
fn wake_mask_preserves_class_and_event_bits() {
    loom::model(|| {
        let mask = Arc::new(ShardWakeMask::new());
        let c1 = class(3);
        let e1 = WakeEvent::DeviceFenceReady;

        let class_signaler = {
            let mask = Arc::clone(&mask);
            thread::spawn(move || mask.signal_class(c1))
        };
        let event_signaler = {
            let mask = Arc::clone(&mask);
            thread::spawn(move || mask.signal_event(e1))
        };
        let drainer = {
            let mask = Arc::clone(&mask);
            thread::spawn(move || (mask.take_events(), mask.take_all()))
        };

        assert!(class_signaler.join().expect("class signaler panicked"));
        assert!(event_signaler.join().expect("event signaler panicked"));
        let (events, drained) = drainer.join().expect("drainer panicked");
        let tail = mask.take_all();

        assert!(
            !events.has_class(c1),
            "take_events must never return or clear size-class bits"
        );
        let event_observations = u8::from(events.has_event(e1))
            + u8::from(drained.has_event(e1))
            + u8::from(tail.has_event(e1));
        assert_eq!(event_observations, 1, "event bit must be observed once");

        let class_observations = u8::from(drained.has_class(c1)) + u8::from(tail.has_class(c1));
        assert_eq!(class_observations, 1, "class bit must be observed once");
        assert!(mask.take_all().is_empty());
    });
}

/// Two threads racing to signal the same class observe exactly one `0 -> 1`
/// edge transition.
#[test]
fn wake_mask_edge_trigger_has_single_winner() {
    loom::model(|| {
        let mask = Arc::new(ShardWakeMask::new());
        let c1 = class(7);

        let first = {
            let mask = Arc::clone(&mask);
            thread::spawn(move || mask.signal_class(c1))
        };
        let second = {
            let mask = Arc::clone(&mask);
            thread::spawn(move || mask.signal_class(c1))
        };

        let first_won = first.join().expect("first signaler panicked");
        let second_won = second.join().expect("second signaler panicked");
        assert_ne!(first_won, second_won, "exactly one rising edge must win");
        assert!(mask.take_all().has_class(c1));
    });
}

/// Clearing a single size class concurrently with another class and an event
/// preserves both unrelated bits.
#[test]
fn wake_mask_take_class_preserves_other_bits() {
    loom::model(|| {
        let mask = Arc::new(ShardWakeMask::new());
        let c1 = class(1);
        let c2 = class(2);
        let e1 = WakeEvent::DecayDue;
        assert!(mask.signal_class(c1));

        let other_class = {
            let mask = Arc::clone(&mask);
            thread::spawn(move || mask.signal_class(c2))
        };
        let event_signaler = {
            let mask = Arc::clone(&mask);
            thread::spawn(move || mask.signal_event(e1))
        };
        let taker = {
            let mask = Arc::clone(&mask);
            thread::spawn(move || mask.take_class(c1))
        };

        assert!(other_class.join().expect("other class panicked"));
        assert!(event_signaler.join().expect("event signaler panicked"));
        assert!(taker.join().expect("class taker panicked"));

        let rest = mask.take_all();
        assert!(!rest.has_class(c1));
        assert!(rest.has_class(c2));
        assert!(rest.has_event(e1));
    });
}

/// Pushing three values through a capacity-2 `CachedSpscSignalRing` exercises
/// full-queue backpressure, `Acquire` index refresh, and wraparound across
/// threads without unbounded spinning.
#[test]
fn spsc_signal_ring_preserves_order_across_threads() {
    loom::model(|| {
        let ring_ptr = Box::into_raw(Box::new(CachedSpscSignalRing::<u64, 2>::new()));
        {
            // SAFETY: `ring_ptr` is uniquely owned and both spawned threads
            // finish and drop their split halves before `Box::from_raw` runs
            // below.
            let (tx, rx) = unsafe { (*ring_ptr).split() };

            let producer = thread::spawn(move || {
                assert_eq!(tx.try_push(11), Ok(()));
                assert_eq!(tx.try_push(22), Ok(()));
                let third = tx.try_push(33);
                (tx, third)
            });

            let consumer = thread::spawn(move || {
                let mut seen = Vec::new();
                for _ in 0..3 {
                    if let Some(value) = rx.try_pop() {
                        seen.push(value);
                    }
                }
                (rx, seen)
            });

            let (tx, third) = producer.join().expect("producer panicked");
            let (rx, mut seen) = consumer.join().expect("consumer panicked");

            while let Some(value) = rx.try_pop() {
                seen.push(value);
            }
            if let Err(pending) = third {
                assert_eq!(tx.try_push(pending), Ok(()));
                seen.push(rx.try_pop().expect("queued final item must be readable"));
            }

            assert_eq!(seen, [11, 22, 33]);
            assert_eq!(rx.try_pop(), None);
        }
        // SAFETY: Both `tx` and `rx` were dropped at the end of the block
        // above after both threads joined, restoring unique ownership.
        unsafe {
            drop(Box::from_raw(ring_ptr));
        }
    });
}

/// Concurrent bidirectional exchange on a `DuplexSignalPair` delivers each
/// direction's message intact and in isolation.
#[test]
fn duplex_signal_pair_exchanges_messages_both_ways() {
    loom::model(|| {
        let pair_ptr = Box::into_raw(Box::new(DuplexSignalPair::<u64, u64, 2>::new()));
        {
            // SAFETY: `pair_ptr` is uniquely owned and both spawned threads
            // finish and drop their endpoints before `Box::from_raw` runs
            // below.
            let (left, right) = unsafe { (*pair_ptr).split() };

            let left_thread = thread::spawn(move || {
                assert_eq!(left.try_send(101), Ok(()));
                let received = left.try_recv();
                (left, received)
            });
            let right_thread = thread::spawn(move || {
                assert_eq!(right.try_send(202), Ok(()));
                let received = right.try_recv();
                (right, received)
            });

            let (left, left_first) = left_thread.join().expect("left endpoint panicked");
            let (right, right_first) = right_thread.join().expect("right endpoint panicked");

            let mut left_msgs = Vec::new();
            if let Some(msg) = left_first {
                left_msgs.push(msg);
            }
            while let Some(msg) = left.try_recv() {
                left_msgs.push(msg);
            }

            let mut right_msgs = Vec::new();
            if let Some(msg) = right_first {
                right_msgs.push(msg);
            }
            while let Some(msg) = right.try_recv() {
                right_msgs.push(msg);
            }

            assert_eq!(left_msgs, [202]);
            assert_eq!(right_msgs, [101]);
        }
        // SAFETY: Both endpoints were dropped at the end of the block above
        // after both threads joined, restoring unique ownership.
        unsafe {
            drop(Box::from_raw(pair_ptr));
        }
    });
}
