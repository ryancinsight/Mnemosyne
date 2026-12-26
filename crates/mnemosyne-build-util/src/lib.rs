//! Internal build-script utility: the single authoritative nightly-rustc
//! detection probe.
//!
//! Several crates gate a nightly-only `#[thread_local]` fast path behind the
//! `nightly_tls` cargo feature plus a build-time probe of the active `rustc`.
//! The probe logic lives here once; consumer `build.rs` scripts are thin
//! callers. This crate is consumed only through `[build-dependencies]` —
//! never from library or binary code.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::env;
use std::process::Command;

/// Emits the `nightly_tls_active` cfg for the calling build script.
///
/// Behavior (identical for every consumer):
/// 1. Declares `cargo::rustc-check-cfg=cfg(nightly_tls_active)` so the cfg is
///    always known to the lint machinery, active or not.
/// 2. When the consuming crate's `nightly_tls` cargo feature is enabled
///    (`CARGO_FEATURE_NIGHTLY_TLS` is set) and `$RUSTC -vV` reports a
///    `release:` line containing `nightly`, emits
///    `cargo::rustc-cfg=nightly_tls_active`.
///
/// No `rerun-if-env-changed=RUSTC` is declared. Cargo keys the build-script
/// unit on the compiler identity, so each toolchain gets its own probe run;
/// tracking the override variable would instead rerun the probe, and rebuild
/// every dependent, whenever builds alternate between a shell that exports
/// `RUSTC` and one that does not.
///
/// A missing or failing `rustc` invocation leaves the cfg inactive: the
/// consumer then compiles its stable (non-`#[thread_local]`) path, which is
/// correct on every toolchain — this is capability detection, not an error
/// fallback.
pub fn emit_nightly_tls_cfg() {
    let feature_enabled = env::var_os("CARGO_FEATURE_NIGHTLY_TLS").is_some();
    for directive in nightly_tls_directives(feature_enabled, rustc_is_nightly) {
        println!("{directive}");
    }
}

/// The directives [`emit_nightly_tls_cfg`] prints, in order. `rustc_is_nightly`
/// runs only when the feature is enabled, so a build without the feature never
/// spawns `rustc`.
fn nightly_tls_directives(
    feature_enabled: bool,
    rustc_is_nightly: impl FnOnce() -> bool,
) -> Vec<&'static str> {
    let mut directives = vec!["cargo::rustc-check-cfg=cfg(nightly_tls_active)"];
    if feature_enabled && rustc_is_nightly() {
        directives.push("cargo::rustc-cfg=nightly_tls_active");
    }
    directives
}

/// Runs `$RUSTC -vV` (falling back to `rustc` when the env var is unset, as
/// during a direct `rustc` invocation outside cargo) and classifies the
/// release channel.
fn rustc_is_nightly() -> bool {
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let Ok(output) = Command::new(rustc).arg("-vV").output() else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    release_is_nightly(&String::from_utf8_lossy(&output.stdout))
}

/// Classifies `rustc -vV` output: nightly iff the `release:` line contains
/// `nightly`. Beta/stable/dev channels and malformed output are not nightly.
fn release_is_nightly(version_output: &str) -> bool {
    version_output.lines().any(|line| {
        line.strip_prefix("release: ")
            .is_some_and(|release| release.contains("nightly"))
    })
}

#[cfg(test)]
mod tests;
