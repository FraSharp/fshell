// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The configuration files the shell reads, and the diagnostic a problem in
//! one becomes.
//!
//! `settings.toml`, `prompt.toml` and `caps.json` all fail the same way: a
//! file the shell asked for cannot be read or parsed. Every reader reports it
//! through [`problem`], so one file reads the same in every invocation that
//! loads it.

use fshell_core::diagnostic::{Diagnostic, ErrorCode};

/// A configuration file the shell read and could not use, described as
/// `path: problem`.
pub fn problem(description: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::for_code(ErrorCode::ConfigurationError, description.to_string())
}
