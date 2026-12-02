// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Utility mode: the same binary, invoked under a utility's name, runs that
//! utility and exits without starting a shell.

use crate::{exit_with_trace, finish_span, trace_span};
use fshell_core::Val;
use fshell_engine::command::Invocation;
use fshell_engine::trace::{SpanOutcome, TraceMode, TraceSink};
use std::sync::Arc;

/// A utility's operands as text; an operand that is not UTF-8 ends the
/// process with a usage error rather than being altered.
pub fn utility_arguments(
    name: &str,
    args: impl Iterator<Item = std::ffi::OsString>,
) -> Vec<String> {
    let raw: Vec<std::ffi::OsString> = args.collect();
    if raw.iter().all(|arg| arg.to_str().is_some()) {
        return raw
            .into_iter()
            .filter_map(|arg| arg.into_string().ok())
            .collect();
    }
    // The in-process utility takes text; the real one takes any bytes.
    if let Some(error) = fshell_engine::multicall::exec_shadowed_utility(name, &raw) {
        fshell_engine::render_diagnostic_early(&fshell_core::diagnostic::Diagnostic::for_code(
            fshell_core::diagnostic::ErrorCode::CommandNotExecutable,
            format!("cannot run the {name} utility: {error}"),
        ));
        std::process::exit(126);
    }
    fshell_engine::render_diagnostic_early(
        &fshell_core::diagnostic::Diagnostic::for_code(
            fshell_core::diagnostic::ErrorCode::InvalidArgument,
            format!("{name}: an argument is not valid UTF-8"),
        )
        .with_help("The in-process utility takes text; the installed one takes any bytes."),
    );
    std::process::exit(2);
}

/// Entry point for `fsh` binary (called before any tokio runtime exists).
/// Creates its own current_thread runtime and drives the utility to completion.
pub fn run_utility(name: &str, args: &[String]) -> ! {
    run_utility_with_trace(name, args, TraceSink::from_env())
}

pub fn run_utility_with_trace(name: &str, args: &[String], trace: Arc<TraceSink>) -> ! {
    // A standalone utility behaves like any Unix filter: when its reader goes
    // away (`ls | head -1`) SIGPIPE ends it quietly, rather than the Rust
    // runtime's ignored SIGPIPE turning every later write into a reported error.
    // SAFETY: restoring the default disposition before any thread is started.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let runtime_span = trace_span(&trace, "process.runtime_init", TraceMode::Utility);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build utility runtime");
    let mut runtime_span = runtime_span;
    finish_span(&mut runtime_span, SpanOutcome::Ok);

    let exit_code = runtime.block_on(run_utility_inner(name, args, trace.clone()));
    exit_with_trace(&trace, exit_code, TraceMode::Utility, SpanOutcome::Exit);
}

/// Core utility logic — runs within any existing tokio runtime.
/// Returns the exit code (caller is responsible for process::exit).
pub(crate) async fn run_utility_inner(name: &str, args: &[String], trace: Arc<TraceSink>) -> i32 {
    let mut route = trace_span(&trace, "utility.execute", TraceMode::Utility);
    match name {
        "ls" => {
            let result = run_ls_utility(args, trace).await;
            finish_span(&mut route, SpanOutcome::Ok);
            result
        }
        _ => {
            fshell_engine::render_diagnostic_early(
                &fshell_core::diagnostic::Diagnostic::for_code(
                    fshell_core::diagnostic::ErrorCode::CommandNotFound,
                    format!("'{name}' is not available as a standalone utility"),
                )
                .with_help(
                    "Run `fsh` for the shell; utilities are chosen by the name it is invoked as.",
                ),
            );
            finish_span(&mut route, SpanOutcome::Error);
            1
        }
    }
}

async fn run_ls_utility(args: &[String], trace: Arc<TraceSink>) -> i32 {
    let mut env = fshell_engine::Env::for_command_with_trace(trace);
    env.trace_mode = TraceMode::Utility;
    env.is_last_stage = true;
    // The final, uncaptured stage renders directly to stdout in `ls_builtin`.
    // Keep the required sender alive for the duration of the call; this path
    // does not emit pipeline payloads.
    let (tx, _rx) = fshell_engine::pipe_channel(1);
    let converted: Vec<Val> = args.iter().map(|s| Val::String(s.clone())).collect();

    // Shadowing never takes an interface away: what the in-process `ls` does
    // not take is the real utility's, run with the whole command line.
    if env.spec_declines(&fshell_builtins::cmd::fs::LS, &converted, false, true) {
        let raw: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
        if let Some(error) = fshell_engine::multicall::exec_shadowed_utility("ls", &raw) {
            env.report_diagnostic(&fshell_core::diagnostic::Diagnostic::for_code(
                fshell_core::diagnostic::ErrorCode::CommandNotExecutable,
                format!("cannot run the ls utility: {error}"),
            ));
            return 126;
        }
    }

    match fshell_builtins::cmd::fs::LS.parse(&converted) {
        Ok(Invocation::Run(arguments)) => {
            match fshell_builtins::ls_builtin(None, arguments, &env, tx, None) {
                Ok(()) => 0,
                Err(e) => {
                    env.report_diagnostic(&e);
                    1
                }
            }
        }
        Ok(Invocation::Help(spec)) => {
            print!("{}", spec.help_text_for_stdout());
            0
        }
        Err(error) => {
            env.report_diagnostic(&error.into());
            2
        }
    }
}
