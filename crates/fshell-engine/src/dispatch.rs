// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Command-name ownership for the compatibility-first router.
//!
//! A command that the shell grammar can express is normally a shell command,
//! but fsh-specific commands (`intent`, `config`, `json`, …) are not utilities
//! on PATH. If a command word names a registered fsh builtin or function and
//! is not a shell builtin or standard utility, the native engine owns the
//! input. A shell command invoked with a flag only its native specification
//! declares (`export -U`) is native's too, because the POSIX builtin of the
//! same name rejects that flag.

use crate::Env;
use crate::command::Invocation;
use fshell_core::Val;
use fshell_core::ast::{Expr, PipelineStage, Stmt, StringPart};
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

/// Whether any shell command reachable from `stmts` is invoked with a flag
/// its native specification declares a native extension: an fsh addition the
/// POSIX builtin of the same name does not accept, as `export -U`.
///
/// Only literal words can be read before evaluation, so an invocation with a
/// word the parser did not spell out keeps the routing it has.
pub(crate) fn uses_native_extension(stmts: &[Stmt], env: &Env) -> bool {
    let mut finder = NativeExtensionFinder { env, found: false };
    visit::walk_stmts(&mut finder, stmts);
    finder.found
}

struct NativeExtensionFinder<'a> {
    env: &'a Env,
    found: bool,
}

impl Visit for NativeExtensionFinder<'_> {
    fn visit_stmt(&mut self, stmt: &Stmt) {
        if !self.found {
            visit::walk_stmt(self, stmt);
        }
    }

    fn visit_stage(&mut self, stage: &PipelineStage) {
        if self.found {
            return;
        }
        if let PipelineStage::CommandCall { name, args, .. } = stage
            && invokes_native_extension(name, args, self.env)
        {
            self.found = true;
            return;
        }
        visit::walk_stage(self, stage);
    }
}

/// Whether a shell command with a registered native specification admits
/// these words and reads one of their flags as a native extension.
fn invokes_native_extension(name: &str, args: &[Expr], env: &Env) -> bool {
    if !is_shell_command(name) {
        return false;
    }
    let Some(spec) = env.command_spec(name) else {
        return false;
    };
    if spec.contract.native_extensions.is_empty() {
        return false;
    }
    let Some(words) = args.iter().map(literal_word).collect::<Option<Vec<_>>>() else {
        return false;
    };
    match spec.parse(&words) {
        Ok(Invocation::Run(arguments)) => spec
            .contract
            .native_extensions
            .iter()
            .any(|id| arguments.flag(id)),
        Ok(Invocation::Help(_)) | Err(_) => false,
    }
}

/// A command word the parser spelled out as literal text.
fn literal_word(expr: &Expr) -> Option<Val> {
    match expr.unpack() {
        Expr::String(parts) => StringPart::literal_text(parts).map(Val::String),
        _ => None,
    }
}
