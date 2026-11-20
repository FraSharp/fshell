// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Command-name ownership for the compatibility-first router.
//!
//! A command that the shell grammar can express is normally a shell command,
//! but fsh-specific commands (`intent`, `config`, `json`, …) are not utilities
//! on PATH. If a command word names a registered fsh builtin or function and
//! is not a shell builtin or standard utility, the native engine owns the
//! input.

use crate::Env;
use fshell_core::ast::{PipelineStage, Stmt};
use fshell_core::visit::{self, Visit};

/// Names that belong to the shell engine even though fsh registers a builtin
/// with the same name.
const SHELL_COMMANDS: &[&str] = &[
    ".",
    "[",
    "alias",
    "bg",
    "break",
    "builtin",
    "cat",
    "cd",
    "command",
    "continue",
    "declare",
    "diff",
    "echo",
    "eval",
    "exec",
    "exit",
    "export",
    "false",
    "fg",
    "getopts",
    "grep",
    "hash",
    "head",
    "jobs",
    "kill",
    "let",
    "local",
    "ls",
    "mapfile",
    "mkdir",
    "printf",
    "pwd",
    "read",
    "readarray",
    "readonly",
    "return",
    "set",
    "shift",
    "shopt",
    "sleep",
    "sort",
    "source",
    "tail",
    "test",
    "times",
    "touch",
    "trap",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "uniq",
    "unset",
    "wait",
    "which",
    "env",
    "ps",
];

/// Whether `name` is a shell-owned command or utility.
pub(crate) fn is_shell_command(name: &str) -> bool {
    SHELL_COMMANDS.contains(&name)
}

/// Whether the router hands this command word to the native engine: an fsh
/// builtin or function that is not also a shell command or standard utility.
///
/// `type` and `command -v` consult this so the answer they give about a name is
/// the engine that would actually run it.
pub fn is_native_command(name: &str, env: &Env) -> bool {
    if is_shell_command(name) {
        return false;
    }
    env.fns.read().contains_key(name)
        || env.get_builtin(name).is_some()
        || env.get_async_builtin(name).is_some()
}

/// Whether any command reachable from `stmts` is native-owned.
pub fn uses_native_command(stmts: &[Stmt], env: &Env) -> bool {
    let mut finder = NativeCommandFinder { env, found: false };
    visit::walk_stmts(&mut finder, stmts);
    finder.found
}

struct NativeCommandFinder<'a> {
    env: &'a Env,
    found: bool,
}

impl Visit for NativeCommandFinder<'_> {
    fn visit_stmt(&mut self, stmt: &Stmt) {
        if !self.found {
            visit::walk_stmt(self, stmt);
        }
    }

    fn visit_stage(&mut self, stage: &PipelineStage) {
        if self.found {
            return;
        }
        if let PipelineStage::CommandCall { name, .. } = stage
            && is_native_command(name, self.env)
        {
            self.found = true;
            return;
        }
        visit::walk_stage(self, stage);
    }
}
