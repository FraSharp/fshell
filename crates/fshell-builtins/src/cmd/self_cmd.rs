// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, OptionSyntax, Positional,
    Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

pub static SELF: CommandSpec = CommandSpec {
    name: "self",
    aliases: &[],
    summary: "Name the running fsh binary",
    description: "Emits the path of the running `fsh`, or with a flag its process id or \
        version; `--info` emits one record with all of them, its build time, commit, \
        profile and the name it was invoked as. `self exec` replaces the shell with a new \
        run of the same binary. `$FSH_EXE` holds the path too.",
    notes: "",
    signature: Signature {
        flags: &[
            Flag::switch("exe", None, Some("exe"), "The binary's path (the default)"),
            Flag::switch("pid", None, Some("pid"), "The shell's process id"),
            Flag::switch(
                "version",
                Some('v'),
                Some("version"),
                "The version and build time",
            ),
            Flag {
                id: "info",
                short: None,
                long: Some("info"),
                aliases: &["structured", "json"],
                value: FlagValue::Switch,
                description: "One record with everything about the binary",
            },
        ],
        subcommands: &[CommandSpec {
            name: "exec",
            aliases: &[],
            summary: "Replace the shell with the same binary",
            description: "Runs the running `fsh` again with ARG..., in place of this shell.",
            notes: "",
            signature: Signature {
                rest: Some(Positional {
                    name: "ARG",
                    kind: ValueKind::Text,
                    description: "An argument for the new run",
                    required: false,
                }),
                options: OptionSyntax::Verbatim,
                ..Signature::NONE
            },
            examples: &[Example {
                input: "self exec -c 'ls | count'",
                explanation: "Run a command line in a fresh shell, which then exits.",
            }],
            related: &[],
            contract: Contract::NONE,
        }],
        subcommand_optional: true,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "self --version",
            explanation: "The version and build time, as `0.2.0 20261120-1738`.",
        },
        Example {
            input: "self --info | map exe git_commit",
            explanation: "The path and the commit it was built from.",
        },
    ],
    related: &["reload"],
    contract: Contract {
        query: true,
        schema: Some(crate::schema::self_schema),
        ..Contract::NONE
    },
};

pub fn self_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    if let Some(exec) = args.subcommand() {
        let exec_args: Vec<String> = exec.rest().iter().map(Val::to_text).collect();
        return do_exec(exec_args, env, span);
    }
    let chosen = ["exe", "pid", "version", "info"]
        .into_iter()
        .filter(|id| args.flag(id))
        .count();
    if chosen > 1 {
        return Err(Diagnostic::for_code(
            ErrorCode::InvalidArgument,
            "self: `--exe`, `--pid`, `--version` and `--info` each choose what to emit; give one",
        )
        .maybe_with_span(span));
    }
    let value = if args.flag("info") {
        Val::Map(fshell_engine::exe::self_info_map())
    } else if args.flag("pid") {
        Val::Int(i64::from(fshell_engine::exe::current_pid()))
    } else if args.flag("version") {
        Val::String(fshell_engine::exe::full_version())
    } else {
        Val::String(env.exe_path.to_string_lossy().to_string())
    };
    let _ = tx.blocking_send(PipelinePayload::Data(Arc::new(value)));
    Ok(())
}

fn do_exec(args: Vec<String>, env: &Env, span: Option<Span>) -> Result<(), Diagnostic> {
    // This replaces the current process. On success it never returns.
    // On failure we surface the OS error as a builtin error.
    if let Some(trace_span) = env.trace.span(
        env.trace_context,
        "process.exec_replace",
        env.trace_mode,
        serde_json::Map::new(),
    ) {
        trace_span.finish(fshell_engine::trace::SpanOutcome::ExecReplaced);
    }
    env.trace.flush();
    match fshell_engine::exe::exec_self(&args) {
        Ok(()) => unreachable!("exec_self should not return on success"),
        Err(e) => Err(
            Diagnostic::for_code(ErrorCode::CommandFailed, format!("self exec: {e}"))
                .with_help("Check that the executable path and arguments are valid")
                .maybe_with_span(span),
        ),
    }
}
