// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Replacing the shell with an external command.

use crate::cmdnotfound::lookup_cached;
use crate::{preflight_external, resolved_program, val_to_cmd_string};
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::Env;
use std::os::unix::process::CommandExt;

/// Whether this launch is the child shell's final command and can replace it.
pub(crate) fn can_exec_final(env: &Env, no_input: bool, name: &str, args: &[String]) -> bool {
    env.exec_dispatch()
        && !env.is_captured
        && no_input
        && (env.pipeline_job.is_none() || env.stdio_plan.is_some())
        && !fshell_engine::traps::pending()
        && !env
            .traps
            .read()
            .contains_key(&fshell_engine::traps::Condition::EXIT)
        && !fshell_engine::undo::owns_step()
        && !crate::structured::is_known_structured_command(name, args)
}

/// Replace the current process with an already-configured external command.
pub(crate) fn exec_prepared(
    mut cmd: std::process::Command,
    name: &str,
    env: &Env,
    span: Option<Span>,
) -> Diagnostic {
    let error = cmd.exec();
    match error.raw_os_error() {
        Some(libc::ENOENT) => {
            let not_found = fshell_engine::command_not_found(name, env, span.clone());
            match lookup_cached(name) {
                Some(install) => not_found.with_help(format!("install it with `{install}`")),
                None => not_found,
            }
        }
        Some(libc::EACCES) => Diagnostic::for_code(
            ErrorCode::PermissionDenied,
            format!("{name}: permission denied"),
        )
        .maybe_with_span(span),
        _ => Diagnostic::for_code(
            ErrorCode::CommandFailed,
            format!("Failed to spawn {name}: {error}"),
        )
        .maybe_with_span(span),
    }
}

/// Builds the same command `run_external` would spawn — capabilities, working
/// directory, exported environment, argument text, the descriptor table and any
/// confinement — and then execs it, so the new image keeps the shell's pid and
/// terminal. Returns only when the command cannot run.
pub fn exec_external(
    name: &str,
    args: Vec<Val>,
    env: &Env,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    preflight_external(name, &args, env, span.clone())?;
    let resolved = resolved_program(name, env);
    let mut cmd = std::process::Command::new(&resolved);
    let cwd = env.cwd();
    if cwd.is_dir() {
        cmd.current_dir(&cwd);
    }
    env.ensure_env_populated();
    {
        let vars = env.vars.read();
        if let Some(Val::Map(map)) = vars.get("env") {
            cmd.env_clear();
            for (key, inherited) in map {
                // The map's key set is the export attribute; a shell assignment
                // to an exported name updates the variable, not the map entry.
                let value = vars.get(key.as_str()).unwrap_or(inherited);
                if matches!(value, Val::Null) {
                    continue;
                }
                cmd.env(key.as_str(), val_to_cmd_string(value));
            }
        }
    }
    let arg_strs: Vec<String> = args.iter().map(val_to_cmd_string).collect();
    cmd.args(&arg_strs);
    // The new image inherits the shell's descriptor table: redirections that
    // apply to the `exec` command are already bound there.
    let failure = |error: std::io::Error| {
        Diagnostic::for_code(ErrorCode::CommandFailed, format!("exec: {name}: {error}"))
            .maybe_with_span(span.clone())
    };
    fshell_engine::descriptors::ChildDescriptors::prepare(&env.descriptors.read())
        .map_err(failure)?
        .attach(&mut cmd)
        .map_err(failure)?;
    crate::confine_external(name, &resolved, env, &mut cmd)?;
    // The new image inherits the terminal, so it must start cooked: a program
    // saves the termios it finds as its own restore baseline.
    let _terminal = fshell_engine::cook_terminal_for_exec()?;
    let error = cmd.exec();
    Err(match error.raw_os_error() {
        Some(libc::ENOENT) => {
            let not_found = fshell_engine::command_not_found(name, env, span.clone());
            match lookup_cached(name) {
                Some(install) => not_found.with_help(format!("install it with `{install}`")),
                None => not_found,
            }
        }
        Some(libc::EACCES) => Diagnostic::for_code(
            ErrorCode::PermissionDenied,
            format!("{name}: permission denied"),
        )
        .maybe_with_span(span.clone()),
        _ => failure(error),
    })
}
