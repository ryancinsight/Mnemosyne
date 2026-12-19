use crate::quantity::BlockBytes;
use crate::route::SizeClass;
use crate::types::{Page, Segment};
use ::std::alloc::{Layout, alloc_zeroed, dealloc};
use themis::NumaNodeId;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct RandomizedTestPolicy;

impl crate::policy::private::Sealed for RandomizedTestPolicy {}
impl crate::policy::AllocPolicy for RandomizedTestPolicy {
    const ENABLE_POISONING: bool = false;
    const ZERO_INITIALIZE: bool = false;
    const RANDOMIZE_ALLOCATION: bool = true;
}

/// Allocates a zeroed test segment and registers it as a mapping, as the arena
/// registers every backend mapping.
///
/// # Safety
///
/// `layout` must be [`segment_layout`]; the segment is released only through
/// [`dealloc_registered_segment`].
unsafe fn alloc_registered_segment(layout: Layout) -> *mut Segment {
    // SAFETY: `layout` is non-zero; nullness is asserted immediately below.
    let mapping = unsafe { alloc_zeroed(layout) };
    assert!(!mapping.is_null(), "segment allocation failed");
    let leaf_layout = Layout::from_size_align(
        crate::types::segment::registry::LEAF_BYTES,
        core::mem::align_of::<core::sync::atomic::AtomicPtr<u8>>(),
    )
    .expect("leaf layout is a positive multiple of the atomic pointer alignment");
    // SAFETY: `mapping` is a fresh, unregistered allocation of `layout.size()`
    // bytes; leaves come from the global allocator and live as long as the
    // registry's static root references them.
    unsafe {
        crate::types::segment::registry::register_mapping(
            mapping,
            layout.size(),
            || ::std::alloc::alloc(leaf_layout),
            |leaf| dealloc(leaf, leaf_layout),
        )
    }
    .expect("a test segment lies inside the registry's address range");
    mapping.cast()
}

/// Unregisters and frees a segment from [`alloc_registered_segment`].
///
/// # Safety
///
/// `segment` must come from [`alloc_registered_segment`] with this `layout`.
unsafe fn dealloc_registered_segment(segment: *mut Segment, layout: Layout) {
    // SAFETY: `segment` matches `layout` from `alloc_registered_segment` with
    // no concurrent or subsequent frees.
    unsafe {
        crate::types::segment::registry::unregister_mapping(segment.cast(), layout.size());
        dealloc(segment.cast(), layout);
    }
}

fn segment_layout() -> Layout {
    Layout::from_size_align(
        crate::constants::SEGMENT_SIZE,
        crate::constants::SEGMENT_SIZE,
    )
    .expect("segment layout uses equal power-of-two size and alignment")
}

#[test]
fn page_struct_size_stays_within_one_cache_line() {
    // Page metadata is hot: every allocation reads and writes
    // `page.free`, `page.alloc_count`, and `page.block_size`. Keeping
    // the struct within a single 64-byte cache line on 64-bit targets
    // ensures the fast path touches only one cache line per page
    // operation.
    assert!(
        core::mem::size_of::<Page>() <= 64,
        "Page exceeds one 64-byte cache line ({} bytes)",
        core::mem::size_of::<Page>()
    );
    #[cfg(not(mnemosyne_loom))]
    {
        assert_eq!(core::mem::size_of::<Page>(), 64);
        assert_eq!(core::mem::align_of::<Page>(), 64);
    }
}

#[cfg(not(mnemosyne_loom))]
#[test]
fn segment_cache_line_layout_isolates_remote_owner_keys_and_pages() {
    use core::mem::{align_of, offset_of, size_of};

    assert_eq!(align_of::<Segment>(), 128);
    assert!(size_of::<Segment>() <= crate::constants::ALLOC_PAGE_BYTES);
    assert_eq!(offset_of!(Segment, ownership) / 64, 0);
    assert_eq!(offset_of!(Segment, free_list_encrypted) / 64, 0);
    assert_eq!(offset_of!(Segment, next_owned_segment), 128);
    assert_eq!(offset_of!(Segment, page_occupied_mask) / 128, 1);
    assert_eq!(offset_of!(Segment, keys), 256);
    assert_eq!(offset_of!(Segment, pages) % 64, 0);
}

#[test]
fn segment_default_free_list_mode_matches_standard_runtime_state() {
    let segment = Segment::default();
    assert!(!segment.free_list_encrypted);
    assert!(unsafe { Segment::free_list_mode_matches(&segment, false) });
    assert!(!unsafe { Segment::free_list_mode_matches(&segment, true) });
}

#[test]
fn free_list_mode_matches_segment_state() {
    let layout = segment_layout();
    let segment_ptr = unsafe { alloc_registered_segment(layout) };
    assert!(
        !segment_ptr.is_null(),
        "alloc_zeroed failed to allocate segment"
    );
    unsafe { Segment::initialize(segment_ptr, segment_ptr as *mut u8, NumaNodeId::ZERO) };

    assert!(unsafe { Segment::free_list_mode_matches(segment_ptr, false) });
    assert!(!unsafe { Segment::free_list_mode_matches(segment_ptr, true) });

    unsafe { (*segment_ptr).free_list_encrypted = true };
    assert!(unsafe { Segment::free_list_mode_matches(segment_ptr, true) });
    assert!(!unsafe { Segment::free_list_mode_matches(segment_ptr, false) });

    unsafe {
        dealloc_registered_segment(segment_ptr, layout);
    }
}

#[test]
// Re-executes the test binary to observe the abort; Miri cannot spawn a
// subprocess, so the assertion is unobservable under it rather than failing.
#[cfg_attr(miri, ignore = "spawns a subprocess")]
fn reclaim_thread_free_if_present_rejects_mismatched_mode() {
    if std::env::var_os("MNEMOSYNE_RECLAIM_MODE_GUARD").is_some() {
        let layout = segment_layout();
        let segment_ptr = unsafe { alloc_registered_segment(layout) };
        assert!(
            !segment_ptr.is_null(),
            "alloc_zeroed failed to allocate segment"
        );
        unsafe {
            Segment::initialize(segment_ptr, segment_ptr as *mut u8, NumaNodeId::ZERO);
            (*segment_ptr).free_list_encrypted = true;
            Page::reclaim_thread_free_if_present_in_segment(segment_ptr, 1, false);
        }
        panic!("raw reclaim path should have aborted on free-list mode mismatch");
    }

    let output = std::process::Command::new(
        std::env::current_exe().expect("invariant: a test binary knows its own path"),
    )
    .env("MNEMOSYNE_RECLAIM_MODE_GUARD", "1")
    .arg("reclaim_thread_free_if_present_rejects_mismatched_mode")
    .arg("--nocapture")
    .output()
    .expect("child test process should run");

    assert!(
        !output.status.success(),
        "raw reclaim path must abort on a mode mismatch; child stderr: {}",
        std::string::String::from_utf8_lossy(&output.stderr)
    );
}

// -- Backward-edge free canary tests ------------------------------------------

mod canary;
mod free_lists;
mod huge_mappings;
mod queue;
