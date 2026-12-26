//! Channel classification and directive tests for the nightly-rustc probe.

use super::{nightly_tls_directives, release_is_nightly};

#[test]
fn nightly_release_line_is_detected() {
    let out = "rustc 1.90.0-nightly (abcdef123 2026-06-30)\n\
               binary: rustc\n\
               commit-hash: abcdef123\n\
               release: 1.90.0-nightly\n\
               host: x86_64-pc-windows-gnu\n";
    assert!(release_is_nightly(out));
}

#[test]
fn stable_release_line_is_not_nightly() {
    let out = "rustc 1.88.0 (deadbeef 2026-05-01)\nrelease: 1.88.0\n";
    assert!(!release_is_nightly(out));
}

#[test]
fn beta_release_line_is_not_nightly() {
    let out = "release: 1.89.0-beta.3\n";
    assert!(!release_is_nightly(out));
}

#[test]
fn nightly_outside_release_line_is_ignored() {
    // `nightly` appearing in another line (e.g. commit description) must
    // not trigger detection; only the `release:` channel counts.
    let out = "rustc 1.88.0 (nightly-fix backport)\nrelease: 1.88.0\n";
    assert!(!release_is_nightly(out));
}

#[test]
fn missing_release_line_is_not_nightly() {
    assert!(!release_is_nightly("binary: rustc\n"));
    assert!(!release_is_nightly(""));
}

const CHECK_CFG: &str = "cargo::rustc-check-cfg=cfg(nightly_tls_active)";
const ACTIVE: &str = "cargo::rustc-cfg=nightly_tls_active";

#[test]
fn check_cfg_is_declared_without_the_feature_and_rustc_is_not_run() {
    let directives = nightly_tls_directives(false, || panic!("rustc probed without the feature"));
    assert_eq!(directives, [CHECK_CFG]);
}

#[test]
fn feature_on_a_stable_rustc_declares_but_does_not_activate() {
    assert_eq!(nightly_tls_directives(true, || false), [CHECK_CFG]);
}

#[test]
fn feature_on_a_nightly_rustc_activates_after_the_declaration() {
    assert_eq!(nightly_tls_directives(true, || true), [CHECK_CFG, ACTIVE]);
}
