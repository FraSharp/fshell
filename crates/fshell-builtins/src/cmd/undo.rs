// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, Val};
use fshell_engine::command::{Arguments, CommandSpec, Contract, Example, Signature};
use fshell_engine::undo::{self, Restoration, UndoError};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::path::Path;
use std::sync::Arc;

pub static UNDO: CommandSpec = CommandSpec {
    name: "undo",
    aliases: &[],
    summary: "Put back the files the last command's redirections wrote",
    description: "Before a `>`, `>>`, `>|` or `<>` redirection writes to a file, the shell \
        records what the file held. `undo` restores the files the most recent command \
        line wrote that way, removing the ones it created, and prints one line per file. \
        Running it again reaches the command before. It changes nothing, and fails, when \
        any of those files has changed since the command finished. Lines typed at the \
        prompt and `-c` commands are recorded; scripts are not.",
    signature: Signature::NONE,
    examples: &[Example {
        input: "undo",
        explanation: "After `sort names.txt > names.txt` emptied the file, get the names back.",
    }],
    related: &["history"],
    contract: Contract::NONE,
};

pub fn undo_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let cwd = env.cwd();
    let undone = undo::undo().map_err(|error| {
        let message = match error {
            UndoError::Changed { command, paths } => {
                let paths: Vec<String> = paths.iter().map(|path| shown(path, &cwd)).collect();
                format!(
                    "`{command}` cannot be undone: {} changed since it ran",
                    paths.join(", ")
                )
            }
            other => other.to_string(),
        };
        Diagnostic::for_code(ErrorCode::CommandFailed, format!("undo: {message}"))
            .maybe_with_span(span)
    })?;
    let lines: Vec<String> = undone
        .files
        .iter()
        .map(|(path, restoration)| {
            let verb = match restoration {
                Restoration::Restored => "restored",
                Restoration::Truncated => "truncated",
                Restoration::Removed => "removed",
            };
            format!("{verb} {}", shown(path, &cwd))
        })
        .collect();
    tokio::spawn(async move {
        for line in lines {
            let payload = PipelinePayload::Data(Arc::new(Val::String(line)));
            if tx.send(payload).await.is_err() {
                return;
            }
        }
    });
    Ok(())
}

fn shown(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd).unwrap_or(path).display().to_string()
}
