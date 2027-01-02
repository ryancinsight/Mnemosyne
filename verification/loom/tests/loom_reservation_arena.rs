//! Loom model for `GlobalReservationArena`'s chunk state machine and pin-guarded
//! reclamation (`EMPTY -> INIT -> ACTIVE <-> PINNED -> RECLAIMING -> EMPTY`).
//!
//! Verifies that:
//! 1. Concurrent `try_acquire` cannot observe a reclaimed/unmapped chunk.
//! 2. `purge_empty_chunks` never reclaims a chunk holding an acquired slot or
//!    an in-flight acquirer pin.
//! 3. After releasing all slots, `purge_empty_chunks` reclaims the chunk cleanly.

use loom::sync::Arc;
use loom::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

const STATE_MASK: usize = 0b11;
const STATE_EMPTY: usize = 0;
const STATE_ACTIVE: usize = 2;
const STATE_RECLAIMING: usize = 3;
const PIN_UNIT: usize = 1 << 2;
const SLOTS: usize = 2;
const ALL_MASK: u64 = (1_u64 << SLOTS) - 1;

struct ModelChunk {
    ctl: AtomicUsize,
    free_bitmap: AtomicU64,
    mapped: AtomicBool,
}

impl ModelChunk {
    fn new_active_all_free() -> Self {
        Self {
            ctl: AtomicUsize::new(STATE_ACTIVE),
            free_bitmap: AtomicU64::new(ALL_MASK),
            mapped: AtomicBool::new(true),
        }
    }

    fn try_acquire(&self) -> Option<usize> {
        let mut cur = self.ctl.load(Ordering::Acquire);
        loop {
            if (cur & STATE_MASK) != STATE_ACTIVE {
                return None;
            }
            match self.ctl.compare_exchange_weak(
                cur,
                cur + PIN_UNIT,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }

        // Must never run against an unmapped chunk.
        assert!(self.mapped.load(Ordering::Acquire), "acquired unmapped chunk");

        let mut free = self.free_bitmap.load(Ordering::Acquire);
        let claimed = loop {
            if free == 0 {
                break None;
            }
            let idx = free.trailing_zeros() as usize;
            let next = free & !(1_u64 << idx);
            match self.free_bitmap.compare_exchange_weak(
                free,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break Some(idx),
                Err(actual) => free = actual,
            }
        };
        self.ctl.fetch_sub(PIN_UNIT, Ordering::Release);
        claimed
    }

    fn release(&self, idx: usize) {
        assert!(self.mapped.load(Ordering::Acquire), "released into unmapped chunk");
        self.free_bitmap.fetch_or(1_u64 << idx, Ordering::Release);
    }

    fn try_purge_empty(&self) -> bool {
        if self.ctl.load(Ordering::Acquire) != STATE_ACTIVE {
            return false;
        }
        if self.free_bitmap.load(Ordering::Acquire) != ALL_MASK {
            return false;
        }
        if self
            .ctl
            .compare_exchange(
                STATE_ACTIVE,
                STATE_RECLAIMING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return false;
        }
        if self.free_bitmap.load(Ordering::Acquire) != ALL_MASK {
            self.ctl.store(STATE_ACTIVE, Ordering::Release);
            return false;
        }
        self.mapped.store(false, Ordering::Release);
        self.ctl.store(STATE_EMPTY, Ordering::Release);
        true
    }
}

#[test]
fn chunk_pin_guards_acquire_against_concurrent_purge() {
    loom::model(|| {
        let chunk = Arc::new(ModelChunk::new_active_all_free());

        let t_acq = {
            let c = Arc::clone(&chunk);
            loom::thread::spawn(move || c.try_acquire())
        };
        let t_purge = {
            let c = Arc::clone(&chunk);
            loom::thread::spawn(move || c.try_purge_empty())
        };

        let acquired = t_acq.join().expect("acquire panicked");
        let purged = t_purge.join().expect("purge panicked");

        assert!(
            !(acquired.is_some() && purged),
            "purge reclaimed chunk while a slot remained acquired"
        );
        if let Some(idx) = acquired {
            assert!(chunk.mapped.load(Ordering::Acquire));
            chunk.release(idx);
            assert!(chunk.try_purge_empty(), "empty chunk must purge cleanly");
        }
        assert!(!chunk.mapped.load(Ordering::Acquire));
        assert_eq!(chunk.ctl.load(Ordering::Acquire), STATE_EMPTY);
    });
}
