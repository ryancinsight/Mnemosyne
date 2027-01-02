//! One allocation route.
//!
//! Alloc, realloc, and free used to recompute `max(size, align)` and the
//! small-class decision independently. Those copies diverged. [`route`] is
//! the only decision: a [`Route`] is either one [`SizeClass`] or a direct
//! mapping, and the direct mapping is [`Route::Large`] or [`Route::Huge`]
//! by whether the adjusted request fits in one segment. Both direct arms
//! take the same arena path; the split is so a later change cannot treat
//! them as the same class index.

use crate::align::Align;
use crate::constants::{
    ALLOC_PAGE_BYTES, MAX_MEDIUM_ALLOC_SIZE, MIN_BLOCK_SIZE, NUM_SIZE_CLASSES, SEGMENT_SIZE,
};
use crate::quantity::RequestedBytes;
use crate::size_class::{class_to_size, size_to_class_nonzero};
use core::alloc::Layout;
use core::fmt;

/// Index of one small size class.
///
/// The page header stores this, not a raw `u8` that could be confused with
/// a page index or a list state.
#[repr(transparent)]
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SizeClass(u8);

impl SizeClass {
    /// Class 0, the 16-byte stride.
    pub const ZERO: Self = Self(0);

    /// `index` when it names a real class.
    #[inline(always)]
    #[must_use]
    pub const fn from_index(index: usize) -> Option<Self> {
        if index < NUM_SIZE_CLASSES {
            Some(Self(index as u8))
        } else {
            None
        }
    }

    /// The class index, suitable for the fixed per-class arrays.
    #[inline(always)]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// The class as the `u8` the page header stores.
    #[inline(always)]
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    /// Block stride of this class, in bytes.
    #[inline(always)]
    #[must_use]
    pub const fn block_size(self) -> usize {
        class_to_size(self.index())
    }
}

impl fmt::Debug for SizeClass {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "size class {}", self.0)
    }
}

impl Default for SizeClass {
    #[inline]
    fn default() -> Self {
        Self::ZERO
    }
}

/// Where a validated request is served from.
///
/// Closed by design, not `#[non_exhaustive]`: the three routes partition every
/// request size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    /// A small size class. The block stride is [`SizeClass::block_size`].
    Small(SizeClass),
    /// Not a small class, and the adjusted request fits in one segment.
    ///
    /// Served by the same direct mapping as [`Route::Huge`].
    Large,
    /// Not a small class, and the adjusted request is larger than one segment.
    ///
    /// Served by the same direct mapping as [`Route::Large`].
    Huge,
}

impl Route {
    /// `true` for [`Route::Small`].
    #[inline(always)]
    #[must_use]
    pub const fn is_small(self) -> bool {
        matches!(self, Self::Small(_))
    }

    /// The small class, or `None` for a direct mapping.
    #[inline(always)]
    #[must_use]
    pub const fn small_class(self) -> Option<SizeClass> {
        match self {
            Self::Small(class) => Some(class),
            Self::Large | Self::Huge => None,
        }
    }

    /// Number of contiguous 64 KiB pages when `layout` routes to the medium
    /// multi-page slab tier (`1..=MAX_MEDIUM_RUN_PAGES`), or `None`.
    #[inline(always)]
    #[must_use]
    pub const fn medium_run_pages(layout: Layout) -> Option<usize> {
        medium_run_pages(layout.size(), layout.align())
    }
}

/// Returns the contiguous 64 KiB page count (`1..=MAX_MEDIUM_RUN_PAGES`) when
/// `(size, align)` falls in the medium multi-page slab tier (above small
/// classes, `<= MAX_MEDIUM_ALLOC_SIZE`, and `align <= ALLOC_PAGE_BYTES`).
#[inline(always)]
#[must_use]
pub const fn medium_run_pages(size: usize, align: usize) -> Option<usize> {
    if size == 0 || !align.is_power_of_two() || align > ALLOC_PAGE_BYTES {
        return None;
    }
    let adjusted = if size > align { size } else { align };
    if matches!(classify(size, align), Route::Large) && adjusted <= MAX_MEDIUM_ALLOC_SIZE {
        Some(adjusted.div_ceil(ALLOC_PAGE_BYTES))
    } else {
        None
    }
}

/// Routes `layout`.
///
/// `layout.size()` and `layout.align()` are not interchangeable arguments:
/// the function takes one [`Layout`]. [`route_parts`] is the same decision
/// for a caller that already holds the two quantities as different types.
///
/// Alignment must be a non-zero power of two, which every [`Layout`] upholds.
/// A request the small classes cannot serve is [`Route::Large`] when
/// `max(size, align)` fits in [`SEGMENT_SIZE`], and [`Route::Huge`] otherwise.
///
/// [`SEGMENT_SIZE`]: crate::constants::SEGMENT_SIZE
#[inline(always)]
#[must_use]
pub const fn route(layout: Layout) -> Route {
    // SAFETY: `Layout::align` is a non-zero power of two.
    let align = unsafe { Align::new_unchecked(layout.align()) };
    route_parts(RequestedBytes::new(layout.size()), align)
}

/// Routes a requested length and an alignment.
///
/// Swapping the arguments does not compile: one is [`RequestedBytes`] and
/// the other is [`Align`].
#[inline(always)]
#[must_use]
pub const fn route_parts(size: RequestedBytes, align: Align) -> Route {
    classify(size.get(), align.as_usize())
}

/// The small-class decision, then large versus huge.
///
/// `align` must be a non-zero power of two. [`route`] establishes that from
/// [`Layout`]; [`route_parts`] establishes it from [`Alignment`].
#[inline(always)]
pub(crate) const fn classify(size: usize, align: usize) -> Route {
    let adjusted = if size > align { size } else { align };
    if align <= MIN_BLOCK_SIZE {
        if let Some(index) = size_to_class_nonzero(adjusted)
            && let Some(class) = SizeClass::from_index(index)
        {
            return Route::Small(class);
        }
    } else if let Some(rounded) = crate::align::checked_align_up(adjusted, align)
        && let Some(index) = size_to_class_nonzero(rounded)
        && let Some(class) = SizeClass::from_index(index)
        && class_to_size(index) & (align - 1) == 0
    {
        return Route::Small(class);
    }
    if adjusted > SEGMENT_SIZE {
        Route::Huge
    } else {
        Route::Large
    }
}

/// `true` when `size` is a small-class request under `align`.
///
/// Same answer as [`route`], returned as the historical `Option<usize>`
/// class index so existing call sites keep their numeric class.
#[inline(always)]
#[must_use]
pub fn small_class_index(size: usize, align: usize) -> Option<usize> {
    let align = Align::new(align)?;
    route_parts(RequestedBytes::new(size), align)
        .small_class()
        .map(SizeClass::index)
}

#[cfg(test)]
mod tests {
    use super::{classify, route, small_class_index};
    use crate::align::Align;
    use crate::constants::{MAX_SMALL_ALLOC_SIZE, MIN_BLOCK_SIZE, SEGMENT_SIZE};
    use crate::quantity::RequestedBytes;
    use crate::size_class::{class_to_size, size_to_class_nonzero};
    use core::alloc::Layout;

    /// The classifier that `small_path_class` implemented before it delegated
    /// to [`route`]. Kept as the oracle that the typed route did not move a
    /// request between the small path and the direct path.
    fn historical_small_class(size: usize, align: usize) -> Option<usize> {
        let adjusted_size = core::cmp::max(size, align);
        if align <= MIN_BLOCK_SIZE {
            return size_to_class_nonzero(adjusted_size);
        }
        let rounded = (adjusted_size + align - 1) & !(align - 1);
        match size_to_class_nonzero(rounded) {
            Some(class) if class_to_size(class) & (align - 1) == 0 => Some(class),
            _ => None,
        }
    }

    #[test]
    fn route_matches_the_historical_small_classifier() {
        let sizes = [
            0,
            1,
            8,
            16,
            24,
            48,
            64,
            100,
            200,
            224,
            512,
            4096,
            8192,
            16_384,
            16_385,
            20_000,
            1 << 20,
            SEGMENT_SIZE,
            SEGMENT_SIZE + 1,
        ];
        let aligns = [1_usize, 2, 8, 16, 32, 64, 128, 256, 4096, 8192];
        for size in sizes {
            for align in aligns {
                let typed = small_class_index(size, align);
                let historical = historical_small_class(size, align);
                assert_eq!(typed, historical, "size {size} align {align}");
                let Ok(layout) = Layout::from_size_align(size, align) else {
                    continue;
                };
                assert_eq!(
                    route(layout).small_class().map(|class| class.index()),
                    typed
                );
            }
        }
    }

    #[test]
    fn direct_mappings_split_at_one_segment_without_becoming_small() {
        let large = Layout::from_size_align(MAX_SMALL_ALLOC_SIZE + 1, 16).expect("layout");
        let huge = Layout::from_size_align(SEGMENT_SIZE + 1, 16).expect("layout");
        assert!(matches!(route(large), super::Route::Large));
        assert!(matches!(route(huge), super::Route::Huge));
        assert!(small_class_index(large.size(), large.align()).is_none());
        assert!(small_class_index(huge.size(), huge.align()).is_none());
    }

    #[test]
    fn route_parts_agrees_with_layout_route() {
        let layout = Layout::from_size_align(200, 64).expect("layout");
        // SAFETY: the layout alignment is a non-zero power of two.
        let align = unsafe { Align::new_unchecked(layout.align()) };
        assert_eq!(
            super::route_parts(RequestedBytes::new(layout.size()), align),
            route(layout)
        );
        let _ = classify(layout.size(), layout.align());
    }

    #[test]
    fn route_classify_handles_usize_max_without_overflow() {
        let align = Align::new(32).expect("align 32");
        assert_eq!(small_class_index(usize::MAX, 32), None);
        assert!(matches!(
            super::route_parts(RequestedBytes::new(usize::MAX), align),
            super::Route::Huge
        ));
    }

    #[test]
    fn medium_run_pages_covers_tier_boundaries() {
        use crate::constants::{ALLOC_PAGE_BYTES, MAX_MEDIUM_ALLOC_SIZE, MAX_MEDIUM_RUN_PAGES};
        assert_eq!(super::medium_run_pages(0, 16), None);
        assert_eq!(super::medium_run_pages(MAX_SMALL_ALLOC_SIZE, 16), None);
        assert_eq!(
            super::medium_run_pages(MAX_SMALL_ALLOC_SIZE + 1, 16),
            Some(1)
        );
        assert_eq!(super::medium_run_pages(ALLOC_PAGE_BYTES, 16), Some(1));
        assert_eq!(super::medium_run_pages(ALLOC_PAGE_BYTES + 1, 16), Some(2));
        assert_eq!(
            super::medium_run_pages(MAX_MEDIUM_ALLOC_SIZE, ALLOC_PAGE_BYTES),
            Some(MAX_MEDIUM_RUN_PAGES)
        );
        assert_eq!(super::medium_run_pages(MAX_MEDIUM_ALLOC_SIZE + 1, 16), None);
        assert_eq!(
            super::medium_run_pages(1024, ALLOC_PAGE_BYTES * 2),
            None,
            "alignment above ALLOC_PAGE_BYTES bypasses medium slabs"
        );
        assert_eq!(
            super::Route::medium_run_pages(
                Layout::from_size_align(ALLOC_PAGE_BYTES * 3, 64).expect("layout")
            ),
            Some(3)
        );
    }
}
