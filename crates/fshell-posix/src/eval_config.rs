// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! How the POSIX evaluator was invoked.

/// How the POSIX evaluator was invoked.
#[derive(Debug, Clone)]
pub struct EvalConfig {
    /// Positional parameters for $1, $2, ... / $@ / $#
    pub positional: Vec<String>,
    /// Whether this evaluation context honours errexit (POSIX: it does not while
    /// evaluating a condition). The *setting* is read live from the env, so
    /// `set -e` inside a script takes effect.
    pub errexit: bool,
    /// How many loops enclose this command in the current function body:
    /// the most `break` and `continue` can leave.
    pub loops: usize,
    /// Whether this is the child shell's final command, which may replace the
    /// child process instead of waiting for it.
    pub exec_final: bool,
}

impl EvalConfig {
    pub fn with_exec_final(&self, exec_final: bool) -> Self {
        Self {
            exec_final: self.exec_final && exec_final,
            ..self.clone()
        }
    }

    pub fn without_exec_final(&self) -> Self {
        Self {
            exec_final: false,
            ..self.clone()
        }
    }
}

impl Default for EvalConfig {
    fn default() -> Self {
        Self {
            positional: Vec::new(),
            // Honoured by default. The *setting* lives in the shell options and is
            // read live, so this flag only ever suppresses errexit in the contexts
            // POSIX exempts (a condition, a `!` pipeline).
            errexit: true,
            loops: 0,
            exec_final: false,
        }
    }
}
