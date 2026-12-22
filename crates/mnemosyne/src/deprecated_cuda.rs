//! The CUDA backend names as the facade exported them without its `cuda`
//! feature, deprecated since 0.13.6.
//!
//! Without the feature none of these backends has a segment pool or TLS slot,
//! so no allocator can use them. Mnemosyne 0.19.0 exports them only with the
//! `cuda` feature. Until then each name keeps both of its meanings: a type
//! alias for the type, and a constant of the same name for the unit value.
#![expect(
    non_upper_case_globals,
    reason = "each constant stands in for a unit struct's value and keeps its name"
)]

macro_rules! deprecated_cuda_backend {
    ($($name:ident => $note:literal),+ $(,)?) => {$(
        #[doc = concat!("Deprecated facade path of [`mnemosyne_backend::", stringify!($name), "`].")]
        #[doc = ""]
        #[doc = "Unusable without the `cuda` feature, which this build lacks."]
        #[deprecated(since = "0.13.6", note = $note)]
        pub type $name = mnemosyne_backend::$name;

        #[doc = concat!("Deprecated facade path of the [`mnemosyne_backend::", stringify!($name), "`] unit value.")]
        #[deprecated(since = "0.13.6", note = $note)]
        pub const $name: mnemosyne_backend::$name = mnemosyne_backend::$name;
    )+};
}

deprecated_cuda_backend!(
    CudaDeviceBackend => "usable only with the `cuda` feature: enable `mnemosyne-memory/cuda`, or name `mnemosyne_backend::CudaDeviceBackend`; Mnemosyne 0.19.0 exports it from the facade only with that feature",
    CudaGddrBackend => "usable only with the `cuda` feature: enable `mnemosyne-memory/cuda`, or name `mnemosyne_backend::CudaGddrBackend`; Mnemosyne 0.19.0 exports it from the facade only with that feature",
    CudaHbmBackend => "usable only with the `cuda` feature: enable `mnemosyne-memory/cuda`, or name `mnemosyne_backend::CudaHbmBackend`; Mnemosyne 0.19.0 exports it from the facade only with that feature",
    CudaHostPinnedBackend => "usable only with the `cuda` feature: enable `mnemosyne-memory/cuda`, or name `mnemosyne_backend::CudaHostPinnedBackend`; Mnemosyne 0.19.0 exports it from the facade only with that feature",
    CudaUnifiedBackend => "usable only with the `cuda` feature: enable `mnemosyne-memory/cuda`, or name `mnemosyne_backend::CudaUnifiedBackend`; Mnemosyne 0.19.0 exports it from the facade only with that feature",
);

/// Returns true if the CUDA unified memory driver was successfully resolved.
///
/// Deprecated facade path of [`mnemosyne_backend::is_cuda_available`].
#[deprecated(
    since = "0.13.6",
    note = "enable `mnemosyne-memory/cuda`, or call `mnemosyne_backend::is_cuda_available`; Mnemosyne 0.19.0 exports it from the facade only with that feature"
)]
#[inline]
pub fn is_cuda_available() -> bool {
    mnemosyne_backend::is_cuda_available()
}
