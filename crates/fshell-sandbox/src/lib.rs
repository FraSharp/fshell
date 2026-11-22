// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Kernel confinement for external commands: Landlock on Linux, the SBPL
//! sandbox on macOS.
//!
//! A sandboxed command is an ordinary child process. Everything that can
//! allocate or fail — reading the policy, building the profile, opening the
//! allowed directories — happens in the parent; the forked child only makes
//! the system calls that enter the sandbox, then execs.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![cfg(unix)]

#[cfg(target_os = "linux")]
mod sandbox_linux;
#[cfg(target_os = "macos")]
pub mod sandbox_macos;

pub use fshell_core::sandbox::{SandboxMode, SandboxProfile};

use std::path::Path;

#[cfg(target_os = "linux")]
use sandbox_linux as platform;
#[cfg(target_os = "macos")]
use sandbox_macos as platform;

/// Why a command could not be confined.
#[derive(Debug)]
pub enum ConfinementError {
    /// The kernel offers no sandbox here (Landlock missing or disabled).
    Unavailable(String),
    /// The policy could not be turned into a kernel profile.
    Invalid(String),
}

impl std::fmt::Display for ConfinementError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) => write!(f, "kernel sandbox unavailable: {reason}"),
            Self::Invalid(reason) => write!(f, "invalid sandbox profile: {reason}"),
        }
    }
}

impl std::error::Error for ConfinementError {}

/// A kernel sandbox prepared for one child process.
pub struct Confinement(platform::Prepared);

impl Confinement {
    /// Prepare `profile` for a command that runs in `cwd`. `Off` needs no
    /// confinement and yields `None`.
    pub fn prepare(profile: &SandboxProfile, cwd: &Path) -> Result<Option<Self>, ConfinementError> {
        if profile.mode == SandboxMode::Off {
            return Ok(None);
        }
        if profile.mode == SandboxMode::Monitor {
            eprintln!(
                "[fshell sandbox:monitor] cwd={} allow_write={:?} deny_write={:?} network={}",
                cwd.display(),
                profile.allow_write_paths,
                profile.deny_write_paths,
                if profile.allow_network {
                    "allow"
                } else {
                    "deny"
                }
            );
        }
        platform::prepare(profile, cwd).map(|prepared| Some(Self(prepared)))
    }

    /// Enter the sandbox in the child, after fork and before exec. The
    /// command keeps what the sandbox needs, such as Linux's ruleset, for as
    /// long as it can spawn.
    pub fn install(self, command: &mut std::process::Command) {
        self.0.install(command);
    }
}

/// Settle an interactive `Prompt` policy before a command runs.
///
/// On a terminal the user confirms that `name` runs confined; answering no
/// refuses to run it. Without a terminal the confined default applies.
pub fn confirm(profile: &SandboxProfile, name: &str, cwd: &Path) -> Result<SandboxProfile, String> {
    let mut settled = profile.clone();
    if profile.mode != SandboxMode::Prompt {
        return Ok(settled);
    }
    settled.mode = SandboxMode::ReadOnlySystem;
    // SAFETY: `isatty` only inspects the descriptor.
    if unsafe { libc::isatty(libc::STDIN_FILENO) } != 1 {
        return Ok(settled);
    }
    eprint!(
        "[fshell sandbox:prompt] Run '{name}' sandboxed (ReadOnlySystem, cwd={}, allow={:?})? [Y/n] ",
        cwd.display(),
        profile.allow_write_paths
    );
    let _ = std::io::Write::flush(&mut std::io::stderr());
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    match answer.trim().to_lowercase().as_str() {
        "n" | "no" => Err("sandbox prompt denied by user".into()),
        _ => Ok(settled),
    }
}
