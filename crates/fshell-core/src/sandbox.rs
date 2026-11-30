// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What a sandboxed external command may do.
//!
//! The policy is plain data so that any layer can carry it: the engine holds
//! one per environment for commands that request explicit confinement, and
//! `fshell-sandbox` turns it into kernel enforcement.

use std::path::PathBuf;

/// High-level sandbox confinement mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum SandboxMode {
    /// Off: Runs without any OS sandboxing restrictions.
    Off,
    /// ReadOnlySystem: Protects the system and sensitive files (/etc, /usr, /bin, /System, ~/.ssh, ~/.aws, etc.)
    /// by blocking write mutations at the OS kernel level, while allowing writes to the working directory ($PWD),
    /// temporary paths (/tmp, /var/tmp), and explicitly permitted paths. (Default)
    #[default]
    ReadOnlySystem,
    /// Isolated: System write protection PLUS network isolation (blocks network socket creation / outbound / inbound).
    Isolated,
    /// Monitor: Logs the sandboxing profile before executing.
    Monitor,
}

impl SandboxMode {
    /// The canonical spellings, in the order the documentation lists them.
    pub const NAMES: [&'static str; 4] = ["off", "read-only-system", "isolated", "monitor"];

    /// The name the mode is stored, displayed and set under.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::ReadOnlySystem => "read-only-system",
            Self::Isolated => "isolated",
            Self::Monitor => "monitor",
        }
    }
}

impl std::fmt::Display for SandboxMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Why a written mode does not name a [`SandboxMode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxModeError {
    /// No mode has this name.
    Unknown(String),
    /// `prompt` is not a mode: confirming a command belongs to the capability
    /// prompt, not to the kernel sandbox.
    Prompt,
}

impl std::fmt::Display for SandboxModeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(name) => write!(
                f,
                "'{name}' is not a sandbox mode; use one of {}",
                SandboxMode::NAMES.join(", ")
            ),
            Self::Prompt => f.write_str("'prompt' is not a sandbox mode"),
        }
    }
}

impl std::error::Error for SandboxModeError {}

impl std::str::FromStr for SandboxMode {
    type Err = SandboxModeError;

    /// The names [`SandboxMode::NAMES`] lists, and `deny-all`, the earlier
    /// spelling of `read-only-system`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(match text {
            "off" => Self::Off,
            "read-only-system" | "deny-all" => Self::ReadOnlySystem,
            "isolated" => Self::Isolated,
            "monitor" => Self::Monitor,
            "prompt" => return Err(SandboxModeError::Prompt),
            other => return Err(SandboxModeError::Unknown(other.to_string())),
        })
    }
}

/// Confinement profile describing kernel sandbox parameters.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SandboxProfile {
    pub mode: SandboxMode,
    /// Paths where file creation / modification is explicitly permitted.
    pub allow_write_paths: Vec<PathBuf>,
    /// Paths where file creation / modification is explicitly blocked.
    pub deny_write_paths: Vec<PathBuf>,
    /// Whether network connections are permitted.
    pub allow_network: bool,
}

impl Default for SandboxProfile {
    fn default() -> Self {
        Self::new(SandboxMode::default())
    }
}

impl SandboxProfile {
    pub fn new(mode: SandboxMode) -> Self {
        let allow_network = !matches!(mode, SandboxMode::Isolated);
        Self {
            mode,
            allow_write_paths: Vec::new(),
            deny_write_paths: Vec::new(),
            allow_network,
        }
    }

    pub fn allow_write(mut self, path: PathBuf) -> Self {
        self.allow_write_paths.push(path);
        self
    }

    pub fn deny_write(mut self, path: PathBuf) -> Self {
        self.deny_write_paths.push(path);
        self
    }

    pub fn with_network(mut self, allow: bool) -> Self {
        self.allow_network = allow;
        self
    }
}
