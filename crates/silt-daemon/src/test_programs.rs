//! What tests that run real programs skip without, and CI, which has them,
//! refuses to skip without: a test that skipped would count as passed.

use std::path::PathBuf;

/// A program `cargo test --workspace` builds beside the tests, such as
/// `silt` or `silt-fake-mcp`. Where `SILT_REQUIRE_BUILT` is set, a missing
/// one fails the test rather than skipping it.
pub(crate) fn built(name: &str) -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.parent()?.to_owned();
    let program = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if program.is_file() {
        return Some(program);
    }
    assert!(std::env::var_os("SILT_REQUIRE_BUILT").is_none(), "CI builds {} before the tests", program.display());
    eprintln!("skipped: build silt and silt-fake-agent first");
    None
}

/// Says why a test skips without Silt's sandbox, or fails it where
/// `SILT_REQUIRE_SANDBOX` says the machine has one.
pub(crate) fn no_sandbox(why: &str) {
    assert!(std::env::var_os("SILT_REQUIRE_SANDBOX").is_none(), "CI can make Silt's sandbox here, but: {why}");
    eprintln!("skipped: {why}");
}
