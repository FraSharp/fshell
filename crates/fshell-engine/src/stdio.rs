// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Output destinations for one external command stage.
//!
//! Redirections are part of a command's identity, not a transformation applied
//! to its output stream. `2>&1` in particular must happen in the child's file
//! descriptor table: merging two token streams after the fact cannot preserve
//! interleaving and adds framing newlines. The planner produces a plan when a
//! command has output redirections; external execution consumes it to wire the
//! child's descriptors, while builtins keep using the pipeline's route stage.
//!
//! `Diagnostic` means the shell's own standard error, `Pipeline` means the next
//! pipeline stage (or the statement boundary), and `File` is a file the planner
//! already opened and capability-checked.

use std::sync::Arc;
use tokio::sync::Mutex;

/// One destination for a child process file descriptor.
#[derive(Clone)]
pub enum StdioTarget {
    /// The next pipeline stage, or the statement boundary for the last stage.
    Pipeline,
    /// The shell's standard error.
    Diagnostic,
    /// A file opened by the pipeline planner.
    File(Arc<Mutex<tokio::fs::File>>),
    /// The descriptor is closed.
    Closed,
}

impl StdioTarget {
    /// Whether both targets name the same open destination.
    ///
    /// This is what makes `2>&1` a descriptor duplication rather than two
    /// independent streams: a writer on either descriptor reaches one reader.
    pub fn same_destination(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Pipeline, Self::Pipeline)
            | (Self::Diagnostic, Self::Diagnostic)
            | (Self::Closed, Self::Closed) => true,
            (Self::File(left), Self::File(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl std::fmt::Debug for StdioTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pipeline => formatter.write_str("Pipeline"),
            Self::Diagnostic => formatter.write_str("Diagnostic"),
            Self::File(_) => formatter.write_str("File"),
            Self::Closed => formatter.write_str("Closed"),
        }
    }
}

/// The output destinations of one command stage.
#[derive(Clone, Debug)]
pub struct StdioPlan {
    pub stdout: StdioTarget,
    pub stderr: StdioTarget,
}

impl StdioPlan {
    /// Whether standard error was duplicated onto standard output.
    pub fn stderr_merges_into_stdout(&self) -> bool {
        self.stdout.same_destination(&self.stderr)
    }
}
