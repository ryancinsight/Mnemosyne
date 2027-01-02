//! [`AtomicFreeList`]: the lock-free cross-thread deallocation queue.
//!
//! One implementation parameterized by [`HeadCodec`], the target's head-word
//! encoding (`super::wide::PackedHead` on 64-bit, `super::narrow::BareHead`
//! otherwise). The push CAS loop, the double-free head check, and the
//! draining swap are written once against the codec, so the two encodings
//! cannot drift apart.

use crate::loom_shim::{AtomicPtr, Ordering};
use crate::types::{Block, Segment};
use core::ptr::NonNull;

#[cfg(target_pointer_width = "64")]
use super::wide::PackedHead as SelectedHead;

#[cfg(not(target_pointer_width = "64"))]
use super::narrow::BareHead as SelectedHead;

/// The target's head-word encoding for [`AtomicFreeList`].
///
/// Only the pure encoding lives here; every operation with a loop or a policy
/// decision (the CAS push, the double-free head check, the draining swap) is
/// written once in the [`AtomicFreeList`] impl parameterized by this ZST.
pub(crate) trait HeadCodec: 'static {
    /// Whether a drain must walk the chain to recover the block count.
    ///
    /// `true` for the bare codec, whose head word stores no counter.
    const COUNT_REQUIRES_WALK: bool;

    /// Reads the head word with `order`.
    fn load(head: &AtomicPtr<Block>, order: Ordering) -> *mut Block;

    /// Attempts to replace head word `current` with `next`.
    fn cas(
        head: &AtomicPtr<Block>,
        current: *mut Block,
        next: *mut Block,
        success: Ordering,
        failure: Ordering,
    ) -> Result<*mut Block, *mut Block>;

    /// Swaps the head word with null and returns the old word.
    fn swap_null(head: &AtomicPtr<Block>, order: Ordering) -> *mut Block;

    /// The block address a head word names (null when the list is empty).
    fn addr(raw: *mut Block) -> *mut Block;

    /// Aborts if `addr` cannot be encoded as a head word.
    fn assert_packable(addr: *mut Block);

    /// Wraps `addr` as a head word, advancing `current`'s tag/count.
    fn pack(addr: *mut Block, current: *mut Block) -> *mut Block;

    /// Aborts if a detached head word violates the encoding's own invariant.
    fn validate(raw: *mut Block);

    /// The number of blocks a detached `raw` chain holds.
    ///
    /// `walked` is the number of nodes the caller walked, or `None` when the
    /// caller skipped the walk because the encoding stores its count. A codec
    /// with `COUNT_REQUIRES_WALK` is only ever called with `Some`.
    fn count_of(raw: *mut Block, walked: Option<usize>) -> usize;
}

/// A lock-free, atomic singly-linked list of blocks.
///
/// Implements atomic push and atomic pop-all operations, matching the
/// deallocation queue pattern from mimalloc. The 64-bit encoding packs a push
/// counter into the high bits of the head pointer so `pop_all` can return the
/// block count in O(1); the 32-bit encoding stores a bare pointer and walks the
/// chain.
pub struct AtomicFreeList {
    pub(crate) head: AtomicPtr<crate::types::Block>,
}

impl Default for AtomicFreeList {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicFreeList {
    /// Creates a new empty `AtomicFreeList`.
    ///
    /// `const` in ordinary builds so `Page::new()` can stay const. Loom's
    /// instrumented atomics are not const-constructible, so the model build
    /// gets a non-const form; nothing in the shipped allocator changes.
    #[cfg(not(mnemosyne_loom))]
    pub const fn new() -> Self {
        Self {
            head: AtomicPtr::new(core::ptr::null_mut()),
        }
    }

    /// Loom-build constructor. See the `cfg(not(mnemosyne_loom))` form above.
    #[cfg(mnemosyne_loom)]
    pub fn new() -> Self {
        Self {
            head: AtomicPtr::new(core::ptr::null_mut()),
        }
    }

    /// Pushes a block onto the atomic list.
    ///
    /// This is used for cross-thread deallocation.
    #[inline]
    pub fn push<P: crate::policy::AllocPolicy>(&self, block: NonNull<Block>) {
        self.push_dynamic(block, P::ENABLE_FREE_LIST_ENCRYPTION);
    }

    /// Pushes a block using the encryption mode recorded by its owning
    /// segment.
    ///
    /// Cross-thread frees may be issued under a different policy type than the
    /// policy that created the block. The segment's mode is therefore the SSOT
    /// for this operation; selecting from the freeing caller's `P` would
    /// recreate the mixed-chain corruption AR-1 prevents.
    #[inline]
    pub fn push_dynamic(&self, block: NonNull<Block>, encrypted: bool) {
        // SAFETY: `block` is a live allocation of this allocator, so the
        // registry maps its chunk and `locate_segment` returns its header and
        // page index with the mapping's provenance.
        let (segment, page_index) = unsafe { crate::types::locate_segment(block.as_ptr().cast()) };
        // SAFETY: the pair was just located for `block`.
        unsafe { self.push_located(block, segment, page_index, encrypted) };
    }

    /// [`Self::push_dynamic`] for a caller that has already located `block`,
    /// so the free path pays one registry lookup rather than one per step.
    ///
    /// # Safety
    ///
    /// `block` must be a live, aligned, exclusively owned small block belonging
    /// to this list's page (not already queued) with provenance covering the
    /// free-list link (ADR 0012). `segment` and `page_index` must be what
    /// [`locate_segment`](crate::types::locate_segment) returns for `block`
    /// (preserving the mapping's provenance), with `page_index > 0` so
    /// `segment` is a live initialized header for the duration of the call.
    #[inline]
    pub unsafe fn push_located(
        &self,
        block: NonNull<Block>,
        segment: *mut Segment,
        page_index: usize,
        encrypted: bool,
    ) {
        // SAFETY: forwarded from this function's contract.
        let _ =
            unsafe { self.push_located_returning_was_empty(block, segment, page_index, encrypted) };
    }

    /// [`Self::push_located`], returning `true` when the winning CAS
    /// transitioned the queue from empty to non-empty.
    ///
    /// # Safety
    ///
    /// `block` must be a live, aligned, exclusively owned small block belonging
    /// to this list's page (not already queued) with provenance covering the
    /// free-list link (ADR 0012). `segment` and `page_index` must be what
    /// [`locate_segment`](crate::types::locate_segment) returns for `block`
    /// (preserving the mapping's provenance), with `page_index > 0` so
    /// `segment` is a live initialized header for the duration of the call.
    #[inline]
    pub unsafe fn push_located_returning_was_empty(
        &self,
        block: NonNull<Block>,
        segment: *mut Segment,
        page_index: usize,
        encrypted: bool,
    ) -> bool {
        // SAFETY: forwarded from this function's contract.
        unsafe { self.push_dynamic_with::<SelectedHead>(block, segment, page_index, encrypted) }
    }

    /// Raw push used by the free-list unit tests to exercise the non-encrypted
    /// path directly.
    ///
    /// The shipped paths never call this: `push_dynamic` reaches
    /// `push_raw_with` through its codec parameter, so this wrapper exists only
    /// for the tests and is compiled only for them. It must only be reached
    /// after the segment's `free_list_encrypted` flag has already been checked;
    /// otherwise the raw path bypasses the XOR metadata entirely and
    /// reintroduces the mode-mismatch invariant the encrypted policy is designed
    /// to prevent.
    #[cfg(test)]
    #[inline]
    pub(crate) fn push_raw(&self, block: NonNull<Block>) {
        // SAFETY: the tests push live blocks of registered segments.
        let (segment, _) = unsafe { crate::types::locate_segment(block.as_ptr().cast()) };
        // SAFETY: `segment` was just located for `block`.
        let _ = unsafe { self.push_raw_with::<SelectedHead>(block, segment) };
    }

    /// Atomically removes all blocks from the list and returns the head and the
    /// count.
    ///
    /// The encoded count is read in O(1); the detached chain is still walked to
    /// detect a cycle and to cross-check that count against the chain length.
    #[inline]
    pub fn pop_all(&self, encrypted: bool, cookie: usize) -> Option<(NonNull<Block>, usize)> {
        self.drain::<SelectedHead, true>(encrypted, cookie)
    }

    /// Raw pop used by the non-encrypted hot path, avoiding the branch and the
    /// unused cookie argument entirely.
    ///
    /// This remains internal-only, because the caller must already have verified
    /// that the page's free-list links are not encrypted.
    #[inline]
    pub(crate) fn pop_all_raw(&self) -> Option<(NonNull<Block>, usize)> {
        self.drain::<SelectedHead, false>(false, 0)
    }

    /// Checks if the atomic list is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        SelectedHead::addr(SelectedHead::load(&self.head, Ordering::Relaxed)).is_null()
    }

    /// Aborts when `block_ptr` is already the queue's head.
    ///
    /// The check is the head and only the head. Walking the chain would read
    /// each block's `next` link, and those links are written non-atomically by
    /// whichever thread pushed them -- a concurrent walk is a data race, which
    /// is what Miri and ThreadSanitizer both reported here. The head is an
    /// atomic load and races with nothing, and it is where a double push lands:
    /// the second push of a block sees the first still on top. A block pushed
    /// twice with other pushes interleaved escapes this guard, and no
    /// race-free O(1) check catches that case -- the free-canary check on the
    /// block itself is the mechanism that does (`Block::check_double_free`).
    ///
    /// It is also the only form that keeps a cross-thread free O(1); the walk
    /// made every push cost the length of the queue.
    #[inline]
    fn assert_not_in_queue<C: HeadCodec>(&self, block_ptr: *mut Block) {
        let head_ptr = C::addr(C::load(&self.head, Ordering::Relaxed));
        if !head_ptr.is_null() && head_ptr == C::addr(block_ptr) {
            crate::abort::abort_on_corruption("Double free detected in AtomicFreeList");
        }
    }

    /// The shared CAS push loop: link `block_ptr` to the observed head, then
    /// publish with a `Release` CAS.
    ///
    /// Returns `true` when the winning CAS transitioned the list from empty to
    /// non-empty.
    ///
    /// `set_next` writes `block_ptr`'s next-link for the observed head before
    /// publication; monomorphization keeps this zero-cost. A `Relaxed` failure
    /// ordering is sound because the failure value is only re-stored into a
    /// block this thread exclusively owns, never dereferenced.
    #[inline]
    fn push_loop<C: HeadCodec>(
        &self,
        block_ptr: *mut Block,
        mut set_next: impl FnMut(*mut Block),
    ) -> bool {
        let mut current = C::load(&self.head, Ordering::Relaxed);
        loop {
            let current_ptr = C::addr(current);
            if current_ptr == block_ptr {
                crate::abort::abort_on_corruption("Double free detected in AtomicFreeList");
            }
            set_next(current_ptr);
            let next = C::pack(block_ptr, current);
            match C::cas(
                &self.head,
                current,
                next,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => return current_ptr.is_null(),
                Err(actual) => current = actual,
            }
        }
    }

    /// Body of [`Self::push_located_returning_was_empty`] for head codec `C`.
    ///
    /// # Safety
    ///
    /// As [`Self::push_located_returning_was_empty`].
    #[inline]
    unsafe fn push_dynamic_with<C: HeadCodec>(
        &self,
        block: NonNull<Block>,
        segment: *mut Segment,
        page_index: usize,
        encrypted: bool,
    ) -> bool {
        let block_ptr = block.as_ptr();
        // SAFETY: `segment` is `block`'s live header (the caller's contract).
        if !unsafe { Segment::free_list_mode_matches(segment.cast_const(), encrypted) } {
            crate::abort::abort_on_corruption(
                "free-list mode mismatch: AtomicFreeList push path does not match the segment",
            );
        }
        if !encrypted {
            // SAFETY: as above.
            return unsafe { self.push_raw_with::<C>(block, segment) };
        }

        C::assert_packable(block_ptr);

        // SAFETY: `segment` and `page_index` are `block`'s located header and
        // in-range page index (the caller's contract), satisfying
        // `cookie_for`'s contract.
        let cookie =
            unsafe { Segment::cookie_for_dynamic(segment.cast_const(), encrypted, page_index) };

        self.assert_not_in_queue::<C>(block_ptr);
        self.push_loop::<C>(block_ptr, |current_ptr| {
            // SAFETY: block_ptr is valid, writeable, aligned memory, exclusive
            // to the pushing thread until the CAS publishes it.
            unsafe {
                (*block_ptr).set_next_dynamic(NonNull::new(current_ptr), encrypted, cookie);
            }
        })
    }

    /// Unencrypted push body for head codec `C`, returning `true` when the
    /// winning CAS transitioned the list from empty to non-empty.
    ///
    /// # Safety
    ///
    /// `segment` must be `block`'s live header, carrying the mapping's
    /// provenance.
    #[inline]
    unsafe fn push_raw_with<C: HeadCodec>(
        &self,
        block: NonNull<Block>,
        segment: *mut Segment,
    ) -> bool {
        let block_ptr = block.as_ptr();
        // SAFETY: `segment` is `block`'s live header (the caller's contract).
        if unsafe { Segment::free_list_encrypted(segment.cast_const()) } {
            crate::abort::abort_on_corruption(
                "raw AtomicFreeList push used while segment free-list links are encrypted",
            );
        }

        C::assert_packable(block_ptr);

        self.assert_not_in_queue::<C>(block_ptr);
        self.push_loop::<C>(block_ptr, |current_ptr| {
            // SAFETY: `block_ptr` is the caller's own block, not yet
            // published to the list, so no other thread can observe it; the
            // raw form matches the segment mode checked on entry.
            unsafe {
                (*block_ptr).set_next_raw(NonNull::new(current_ptr));
            }
        })
    }

    /// Detaches the whole chain and returns its head (or `None`) and count.
    ///
    /// `VERIFY` requests a chain walk even when the codec stores its count, so
    /// the encoded count is cross-checked against the chain length. A codec
    /// that cannot recover its count without a walk
    /// ([`HeadCodec::COUNT_REQUIRES_WALK`]) always walks.
    #[inline]
    fn drain<C: HeadCodec, const VERIFY: bool>(
        &self,
        encrypted: bool,
        cookie: usize,
    ) -> Option<(NonNull<Block>, usize)> {
        let raw = C::swap_null(&self.head, Ordering::Acquire);
        C::validate(raw);
        let head = NonNull::new(C::addr(raw))?;

        let walked = if C::COUNT_REQUIRES_WALK || VERIFY {
            Some(walked_chain_len(head, encrypted, cookie))
        } else {
            None
        };
        let count = C::count_of(raw, walked);
        Some((head, count))
    }
}

/// Walks a detached chain, returning its node count and rejecting a cycle.
///
/// # Panics
///
/// Aborts the process via [`crate::abort::abort_on_corruption`] if the chain
/// exceeds `ALLOC_PAGE_BYTES` nodes, which can only mean a corrupted cycle.
#[inline]
fn walked_chain_len(head: NonNull<Block>, encrypted: bool, cookie: usize) -> usize {
    let mut walked = 0usize;
    let mut current = Some(head);
    while let Some(node) = current {
        walked += 1;
        if walked > crate::constants::ALLOC_PAGE_BYTES {
            crate::abort::abort_on_corruption("Cycle detected in AtomicFreeList");
        }
        // SAFETY: `node` came from the detached chain, so it is a live block;
        // the mode and cookie are the ones its page recorded.
        current = unsafe {
            if encrypted {
                (*node.as_ptr()).get_next_dynamic(encrypted, cookie)
            } else {
                (*node.as_ptr()).get_next_raw()
            }
        };
    }
    walked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::SEGMENT_SIZE;
    use crate::policy::{HardenedPolicy, StandardPolicy};
    use crate::quantity::BlockBytes;
    use crate::route::SizeClass;
    use crate::types::segment::registry;
    use crate::types::{Page, locate_segment};
    use ::std::alloc::{Layout, alloc, alloc_zeroed, dealloc};
    use themis::NumaNodeId;

    fn segment_layout() -> Layout {
        Layout::from_size_align(SEGMENT_SIZE, SEGMENT_SIZE)
            .expect("segment layout uses equal power-of-two size and alignment")
    }

    /// # Safety
    ///
    /// `layout` must be [`segment_layout`]; release only via
    /// [`dealloc_registered_segment`].
    unsafe fn alloc_registered_segment(layout: Layout) -> *mut Segment {
        // SAFETY: `layout` is non-zero; nullness is asserted immediately below.
        let mapping = unsafe { alloc_zeroed(layout) };
        assert!(!mapping.is_null(), "segment allocation failed");
        let leaf_layout = Layout::from_size_align(
            registry::LEAF_BYTES,
            core::mem::align_of::<core::sync::atomic::AtomicPtr<u8>>(),
        )
        .expect("leaf layout is a positive multiple of atomic pointer alignment");
        // SAFETY: `mapping` is a fresh unregistered allocation of `layout.size()`
        // bytes; leaves live as long as the registry root references them.
        unsafe {
            registry::register_mapping(
                mapping,
                layout.size(),
                || alloc(leaf_layout),
                |leaf| dealloc(leaf, leaf_layout),
            )
        }
        .expect("test segment lies inside the registry address range");
        mapping.cast()
    }

    /// # Safety
    ///
    /// `segment` must come from [`alloc_registered_segment`] with `layout`.
    unsafe fn dealloc_registered_segment(segment: *mut Segment, layout: Layout) {
        // SAFETY: `segment` matches `layout` with no concurrent accesses.
        unsafe {
            registry::unregister_mapping(segment.cast(), layout.size());
            dealloc(segment.cast(), layout);
        }
    }

    #[test]
    fn push_located_returning_was_empty_reports_empty_transitions_in_standard_mode() {
        const PAGE_INDEX: usize = 1;
        let layout = segment_layout();
        // SAFETY: allocated with `segment_layout` and freed below.
        let segment_ptr = unsafe { alloc_registered_segment(layout) };
        // SAFETY: `segment_ptr` is aligned to `SEGMENT_ALIGN` and exclusively owned.
        unsafe {
            Segment::initialize(segment_ptr, segment_ptr.cast(), NumaNodeId::ZERO);
            let page = &raw mut (*segment_ptr).pages[PAGE_INDEX];
            (*page).block_size = BlockBytes::new(16);
            (*page).size_class = SizeClass::from_index(0).expect("size class");
            let page_start = Page::page_start_in_segment(segment_ptr, PAGE_INDEX);
            Page::initialize_free_list_in_segment::<StandardPolicy>(
                segment_ptr,
                PAGE_INDEX,
                page_start,
                0,
            );

            let block_a = Page::pop_block::<StandardPolicy>(page);
            let block_b = Page::pop_block::<StandardPolicy>(page);
            let block_c = Page::pop_block::<StandardPolicy>(page);
            let (seg_a, idx_a) = locate_segment(block_a.as_ptr().cast());
            let (seg_b, idx_b) = locate_segment(block_b.as_ptr().cast());
            let (seg_c, idx_c) = locate_segment(block_c.as_ptr().cast());
            let queue = &raw const (*page).thread_free;

            assert!((*queue).push_located_returning_was_empty(block_a, seg_a, idx_a, false));
            assert!(!(*queue).push_located_returning_was_empty(block_b, seg_b, idx_b, false));

            let (_, count) = (*queue).pop_all_raw().expect("queue must contain 2 blocks");
            assert_eq!(count, 2);

            assert!((*queue).push_located_returning_was_empty(block_c, seg_c, idx_c, false));
            let (_, drained_count) = (*queue).pop_all_raw().expect("queue must contain 1 block");
            assert_eq!(drained_count, 1);

            dealloc_registered_segment(segment_ptr, layout);
        }
    }

    #[test]
    fn push_located_returning_was_empty_reports_empty_transitions_in_encrypted_mode() {
        const PAGE_INDEX: usize = 1;
        let layout = segment_layout();
        // SAFETY: allocated with `segment_layout` and freed below.
        let segment_ptr = unsafe { alloc_registered_segment(layout) };
        // SAFETY: `segment_ptr` is aligned to `SEGMENT_ALIGN` and exclusively owned.
        unsafe {
            Segment::initialize(segment_ptr, segment_ptr.cast(), NumaNodeId::ZERO);
            (*segment_ptr).free_list_encrypted = true;
            let page = &raw mut (*segment_ptr).pages[PAGE_INDEX];
            (*page).block_size = BlockBytes::new(16);
            (*page).size_class = SizeClass::from_index(0).expect("size class");
            let page_start = Page::page_start_in_segment(segment_ptr, PAGE_INDEX);
            Page::initialize_free_list_in_segment::<HardenedPolicy>(
                segment_ptr,
                PAGE_INDEX,
                page_start,
                0,
            );

            let block_a = Page::pop_block::<HardenedPolicy>(page);
            let block_b = Page::pop_block::<HardenedPolicy>(page);
            let block_c = Page::pop_block::<HardenedPolicy>(page);
            let cookie = Segment::cookie_for::<HardenedPolicy>(segment_ptr, PAGE_INDEX);
            let (seg_a, idx_a) = locate_segment(block_a.as_ptr().cast());
            let (seg_b, idx_b) = locate_segment(block_b.as_ptr().cast());
            let (seg_c, idx_c) = locate_segment(block_c.as_ptr().cast());
            let queue = &raw const (*page).thread_free;

            assert!((*queue).push_located_returning_was_empty(block_a, seg_a, idx_a, true));
            assert!(!(*queue).push_located_returning_was_empty(block_b, seg_b, idx_b, true));

            let (_, count) = (*queue)
                .pop_all(true, cookie)
                .expect("queue must contain 2 blocks");
            assert_eq!(count, 2);

            assert!((*queue).push_located_returning_was_empty(block_c, seg_c, idx_c, true));
            let (_, drained_count) = (*queue)
                .pop_all(true, cookie)
                .expect("queue must contain 1 block");
            assert_eq!(drained_count, 1);

            dealloc_registered_segment(segment_ptr, layout);
        }
    }
}
