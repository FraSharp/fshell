// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::{ErrorCode, ShellError, Val};
use fshell_engine::command::{Arguments, CommandSpec, Contract, Example, OptionSyntax, Signature};
use fshell_engine::{Env, PipeSender, PipeStream};
use miette::SourceSpan;

pub static COMMAND: CommandSpec = CommandSpec {
    name: "command",
    aliases: &[],
    summary: "Run an external command, bypassing functions and builtins",
    description: "Runs the program COMMAND names on PATH even when a function, alias \
        or builtin has the same name, as `command ls` reaches the system `ls`. The \
        program runs as any external command does, with the same capabilities, \
        sandbox and exit status.",
    signature: Signature {
        positionals: &[crate::cmd::misc::COMMAND_LINE.0],
        rest: Some(crate::cmd::misc::COMMAND_LINE.1),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[Example {
        input: "command ls -F",
        explanation: "The system ls, whatever `ls` means in the shell.",
    }],
    related: &["exec", "which", "type"],
    contract: Contract::NONE,
};

/// The fallback owns capabilities, process lifecycle, status, output
/// draining and sandboxing exactly as for a bare external command; this
/// builtin does not launch its own subprocess. POSIX's `command` frontend
/// keeps its own standard lookup.
pub async fn command_builtin(
    input: Option<PipeStream>,
    args: Arguments,
    env: Env,
    output: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let name = args
        .operand("COMMAND")
        .map(Val::to_text)
        .unwrap_or_default();
    if name.is_empty() {
        return Err(ShellError::new(
            ErrorCode::InvalidArgument,
            "command: expected an external command name",
        )
        .with_exit_status(2)
        .maybe_with_span(span));
    }
    launch(&name, args.rest().to_vec(), input, env, output, span).await
}

/// Run `name` through the external-command fallback with this builtin's
/// stage position, input and output.
pub(crate) async fn launch(
    name: &str,
    args: Vec<Val>,
    input: Option<PipeStream>,
    env: Env,
    output: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let handler = env.get_async_fallback_handler().ok_or_else(|| {
        ShellError::new(
            ErrorCode::CommandNotFound,
            "external command execution is unavailable",
        )
        .maybe_with_span(span)
    })?;
    let has_next = !env.is_last_stage;
    handler(name, args, input, env, output, has_next, span).await
}
