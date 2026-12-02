// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `trap`: what the shell does on a signal or when it leaves.

use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, OptionSyntax, Positional, Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};

pub static TRAP: CommandSpec = CommandSpec {
    name: "trap",
    aliases: &[],
    summary: "Run an action on a signal or when the shell leaves",
    description: "`trap ACTION CONDITION...` runs ACTION, fsh code, when the shell receives \
        one of the signals named (`INT`, `TERM`, `USR1`, with or without `SIG`, or by \
        number), or with `EXIT` or `0` when the shell leaves. The action runs after the \
        command that was running ends, keeps `$?` as it was, and leaves the shell when it \
        runs `exit`. An ACTION of `''` ignores the signals, in this shell and the commands \
        it starts; `-`, a lone CONDITION, or a leading number puts them back to their \
        default. Without arguments, or with `-p`, it prints the traps as `trap` commands. \
        Both engines share the traps.",
    notes: "",
    signature: Signature {
        rest: Some(Positional {
            name: "ARGUMENT",
            kind: ValueKind::Any,
            description: "The action, then the conditions",
            required: false,
        }),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "trap 'rm -f $tmp' EXIT",
            explanation: "Remove a temporary file however the script ends.",
        },
        Example {
            input: "trap 'echo reloading; source conf.fsh' HUP",
            explanation: "Reload the configuration on SIGHUP.",
        },
        Example {
            input: "trap '' INT",
            explanation: "Ignore Ctrl-C.",
        },
    ],
    related: &["kill", "on"],
    contract: Contract::NONE,
};

pub fn trap_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let words: Vec<String> = args.rest().iter().map(Val::to_text).collect();
    let listing = fshell_engine::traps::set(env, &words, false).map_err(|message| {
        Diagnostic::for_code(ErrorCode::InvalidArgument, message).maybe_with_span(span)
    })?;
    if !listing.is_empty() {
        let _ = tx.blocking_send(PipelinePayload::Bytes(listing.into_bytes().into()));
    }
    Ok(())
}
