//! Hosted fixed storage always binds the Mnemosyne allocator.
use mnemosyne_core::region::{self, policy::Bound};
type Owner = Bound<crate::Mnemosyne>;
pub use region::RegionError;
/// Uninitialized typed storage with a stable address.
pub type Region<T, const MIN_ALIGN: usize = 1> = region::Region<T, MIN_ALIGN, Owner>;
/// Fully initialized fixed storage with element destruction.
pub type RegionSlice<T> = region::RegionSlice<T, Owner>;
/// Uninitialized bytes with runtime alignment.
pub type ByteRegion = region::ByteRegion<Owner>;
