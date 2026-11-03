//! Specifications of fshell's current implementation boundaries.
//!
//! Tests use production constructors and entrypoints. Each target names the
//! contract family it exercises; assertions retain typed outcomes and errors.

pub mod compatibility;

use std::io;
use std::path::PathBuf;

pub const SHELL_EXECUTABLE_VARIABLE: &str = "FSHELL_TEST_EXECUTABLE";

/// The orchestration layer provides the exact Cargo-selected shell artifact.
/// Never guess a target directory or silently skip executable specifications.
pub fn shell_executable() -> io::Result<PathBuf> {
    artifact(SHELL_EXECUTABLE_VARIABLE)
}

/// An absolute artifact path the runner prepared and passed in `variable`:
/// the shell, a conformance instrument or a reference shell.
pub fn artifact(variable: &str) -> io::Result<PathBuf> {
    let path = std::env::var_os(variable)
        .map(PathBuf::from)
        .ok_or_else(|| {
            io::Error::other(format!(
                "{variable} is required; use cargo run -p fshell-test-runner"
            ))
        })?;
    if !path.is_absolute() {
        return Err(io::Error::other(format!(
            "{variable} must be an absolute artifact path"
        )));
    }
    Ok(path)
}
