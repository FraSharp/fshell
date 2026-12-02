// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, FxIndexMap, Val};
use fshell_engine::command::{Arguments, CommandSpec, Contract, Example, Flag, Signature};
use fshell_engine::undo::{self, Pending, Restoration, UndoError};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::path::Path;
use std::sync::Arc;
use ustr::ustr;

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
    notes: "",
    signature: Signature {
        flags: &[Flag::switch(
            "list",
            Some('l'),
            Some("list"),
            "One record per step `undo` can reach, newest first, changing nothing",
        )],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "undo",
            explanation: "After `sort names.txt > names.txt` emptied the file, get the names back.",
        },
        Example {
            input: "undo --list | limit 1",
            explanation: "What the next `undo` would do, and whether it still can.",
        },
    ],
    related: &["history"],
    contract: Contract {
        query: true,
        schema: Some(crate::schema::undo_schema),
        ..Contract::NONE
    },
};

pub fn undo_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let cwd = env.cwd();
    if args.flag("list") {
        let steps = undo::pending().map_err(|error| {
            Diagnostic::for_code(ErrorCode::CommandFailed, format!("undo: {error}"))
                .maybe_with_span(span)
        })?;
        for step in steps {
            let record = Arc::new(pending_record(&step, &cwd));
            if tx.blocking_send(PipelinePayload::Data(record)).is_err() {
                break;
            }
        }
        return Ok(());
    }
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
        .map(|(path, restoration)| format!("{} {}", verb(*restoration), shown(path, &cwd)))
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

/// A step `undo` can reach: its command, what reverting it does to each
/// file, and the files changed since, which stop it.
fn pending_record(step: &Pending, cwd: &Path) -> Val {
    let files = step
        .files
        .iter()
        .map(|(path, restoration)| {
            let mut file = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            file.insert(ustr("path"), Val::String(shown(path, cwd)));
            let action = match restoration {
                Restoration::Restored => "restore",
                Restoration::Truncated => "truncate",
                Restoration::Removed => "remove",
            };
            file.insert(ustr("action"), Val::String(action.to_string()));
            Val::Map(file)
        })
        .collect();
    let changed = step
        .changed
        .iter()
        .map(|path| Val::String(shown(path, cwd)))
        .collect();
    let mut record = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
    record.insert(ustr("command"), Val::String(step.command.clone()));
    record.insert(ustr("files"), Val::List(files));
    record.insert(ustr("changed"), Val::List(changed));
    Val::Map(record)
}

fn verb(restoration: Restoration) -> &'static str {
    match restoration {
        Restoration::Restored => "restored",
        Restoration::Truncated => "truncated",
        Restoration::Removed => "removed",
    }
}

fn shown(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd).unwrap_or(path).display().to_string()
}
