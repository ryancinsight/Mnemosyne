//! Page initialization helpers extracted from `cold.rs` to keep the cold
//! routing module compact while preserving the single non-generic setup path.

use crate::local_alloc::ThreadAllocator;
use core::ptr::NonNull;
use mnemosyne_arena::HasSegmentPool;
use mnemosyne_core::types::{Page, Segment};

impl<B: HasSegmentPool> ThreadAllocator<B> {
    /// Computes the free-list randomisation seed for a new page.
    ///
    /// Returns `rng ^ ptr_bits ^ class_hash` when `randomize` is `true`,
    /// otherwise `0` without advancing the RNG. Accepts `randomize` as a plain
    /// `bool` so callers can pass `P::RANDOMIZE_ALLOCATION` from a generic
    /// context; the compiler constant-folds the branch in both cases.
    #[inline(always)]
    fn page_init_random(&mut self, randomize: bool, ptr_bits: u64, class: usize) -> u64 {
        if randomize {
            self.next_random() ^ ptr_bits ^ (class as u64).rotate_left(17)
        } else {
            0
        }
    }

    /// Stamps metadata, builds the free list, and enqueues a page into the
    /// active list for `class` — non-generic dynamic variant.
    ///
    /// Called from `alloc_cold_raw<B>` which passes runtime bool values for
    /// `enable_encryption` and `randomize`.
    ///
    /// Returns `false` if re-committing a previously decommitted page fails.
    ///
    /// # Safety
    ///
    /// Same contract as `setup_and_activate_page`.
    #[inline(always)]
    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "the dynamic page setup keeps the segment metadata inputs explicit"
    )]
    pub(super) unsafe fn setup_and_activate_page_dynamic(
        &mut self,
        page: *mut Page,
        segment: *mut Segment,
        page_index: usize,
        class: usize,
        block_size: usize,
        enable_encryption: bool,
        randomize: bool,
    ) -> bool {
        let page_bit = 1_u32 << page_index;
        // SAFETY: `segment` is exclusively owned and `page_index` is in
        // `1..PAGES_PER_SEGMENT`.
        let page_start = unsafe { Page::page_start_in_segment(segment, page_index) };
        if (unsafe { (*segment).page_reset_mask } & page_bit) != 0 {
            if B::SUPPORTS_DECOMMIT
                && !unsafe { B::commit(page_start, mnemosyne_core::constants::ALLOC_PAGE_BYTES) }
            {
                return false;
            }
            // SAFETY: exclusive ownership of `segment`.
            unsafe {
                (*segment).page_reset_mask &= !page_bit;
                if B::DECOMMIT_ZEROES_ON_RECOMMIT {
                    (*segment).page_zeroed_mask |= page_bit;
                }
            }
        }
        // Clear any stale wake bit left over from a prior lifecycle of this page.
        // SAFETY: `segment` is live and exclusively owned.
        let _ = unsafe { Segment::take_remote_free_page(segment, page_index) };

        let random_value = self.page_init_random(randomize, page as u64, class);
        // SAFETY: `page` is a live interior page of `segment` exclusively
        // owned by this allocator; the field writes are unaliased.
        unsafe {
            (*page).block_size = match mnemosyne_core::BlockBytes::from_small_stride(block_size) {
                Some(bytes) => bytes,
                None => mnemosyne_core::abort::abort_on_corruption(
                    "small-page block stride does not fit in BlockBytes",
                ),
            };
            (*page).size_class = match mnemosyne_core::SizeClass::from_index(class) {
                Some(size_class) => size_class,
                None => mnemosyne_core::abort::abort_on_corruption(
                    "size class index is outside the class table",
                ),
            };
            Page::initialize_free_list_in_segment_dynamic(
                segment,
                page_index,
                page_start,
                random_value,
                enable_encryption,
                randomize,
            );
            self.push_active_page(NonNull::new_unchecked(page), class);
        }
        true
    }
}
