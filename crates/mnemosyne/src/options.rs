use crate::MnemosyneOptions;

/// Returns the current allocator configuration options snapshot.
#[inline]
pub fn get_options() -> MnemosyneOptions {
    mnemosyne_core::options::get_options()
}

/// Configures the allocator runtime settings programmatically.
///
/// Modifies the global settings. Can be called at runtime; changes apply
/// to subsequent allocator operations. If the purge cadence is changed
/// to a non-zero value and background purger was inactive, starts the
/// background decay engine thread. An active worker updates its wait when
/// the cadence changes and stops when the cadence becomes zero.
#[inline]
pub fn configure(options: MnemosyneOptions) {
    mnemosyne_core::options::set_options(options);
    mnemosyne_local::internal::mark_options_initialized();
    mnemosyne_decay::init_decay_engine();
}
