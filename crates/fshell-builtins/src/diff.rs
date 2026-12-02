// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::CapAction;
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Positional, Shadowing, Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;
use ustr::ustr;

enum DiffError {
    Failure(Diagnostic),
    DownstreamClosed,
}

impl From<Diagnostic> for DiffError {
    fn from(error: Diagnostic) -> Self {
        Self::Failure(error)
    }
}

fn names_stdin(args: &Arguments) -> bool {
    args.operands().iter().any(|file| file.to_text() == "-")
}

pub static DIFF: CommandSpec = CommandSpec {
    name: "diff",
    aliases: &[],
    summary: "Compare two files line by line",
    description: "Compares the files line by line, position against position, and \
        emits a record for each line that differs: `type` is `removed` for the \
        first file's line and `added` for the second's, with its `line_number` \
        and `content`.",
    notes: "",
    signature: Signature {
        positionals: &[
            Positional {
                name: "FILE1",
                kind: ValueKind::Path,
                description: "",
                required: true,
            },
            Positional {
                name: "FILE2",
                kind: ValueKind::Path,
                description: "",
                required: true,
            },
        ],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "diff old.txt new.txt | filter type == \"added\"",
        explanation: "The lines new.txt has where old.txt differs.",
    }],
    related: &[],
    contract: Contract {
        shadows: Some(Shadowing {
            defers: Some(names_stdin),
            ..Shadowing::NONE
        }),
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn diff_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let file = |name| args.operand(name).map(Val::to_text).unwrap_or_default();
    let (file1, file2) = (file("FILE1"), file("FILE2"));
    let file1 = env.resolve_path(file1);
    let file2 = env.resolve_path(file2);
    env.enforce_capability("diff", CapAction::ReadFile(file1.clone()))?;
    env.enforce_capability("diff", CapAction::ReadFile(file2.clone()))?;
    let env = env.clone();
    tokio::spawn(async move {
        match run_diff(&file1, &file2, &tx).await {
            Err(DiffError::Failure(error)) => {
                let diag = fshell_core::diagnostic::Diagnostic::engine(
                    fshell_core::diagnostic::ErrorCode::PipelineError,
                    error.to_string(),
                );
                env.record_stage_failure(diag.clone());
                let _ = tx.send(PipelinePayload::diagnostic(diag)).await;
            }
            Err(DiffError::DownstreamClosed) | Ok(()) => {}
        }
    });

    Ok(())
}

async fn run_diff(
    file1: &std::path::Path,
    file2: &std::path::Path,
    tx: &PipeSender,
) -> Result<(), DiffError> {
    let content1 = tokio::fs::read_to_string(file1)
        .await
        .map_err(|e| Diagnostic::from(format!("Failed to read {}: {}", file1.display(), e)))?;
    let content2 = tokio::fs::read_to_string(file2)
        .await
        .map_err(|e| Diagnostic::from(format!("Failed to read {}: {}", file2.display(), e)))?;

    let lines1: Vec<&str> = content1.lines().collect();
    let lines2: Vec<&str> = content2.lines().collect();

    // Simple line-by-line diff
    let max_len = lines1.len().max(lines2.len());

    for (line_num, i) in (1..).zip(0..max_len) {
        let line1 = lines1.get(i);
        let line2 = lines2.get(i);

        match (line1, line2) {
            (Some(l1), Some(l2)) if l1 == l2 => {
                // Lines are the same, skip
            }
            (Some(l1), Some(l2)) => {
                // Lines differ
                send_diff_entry(tx, "removed", l1, line_num).await?;
                send_diff_entry(tx, "added", l2, line_num).await?;
            }
            (Some(l1), None) => {
                send_diff_entry(tx, "removed", l1, line_num).await?;
            }
            (None, Some(l2)) => {
                send_diff_entry(tx, "added", l2, line_num).await?;
            }
            (None, None) => {}
        }
    }

    Ok(())
}

async fn send_diff_entry(
    tx: &PipeSender,
    diff_type: &str,
    content: &str,
    line: usize,
) -> Result<(), DiffError> {
    let mut map = fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
    map.insert(ustr("type"), Val::String(diff_type.to_string()));
    map.insert(ustr("content"), Val::String(content.to_string()));
    map.insert(ustr("line_number"), Val::Int(line as i64));

    tx.send(PipelinePayload::Data(Arc::new(Val::Map(map))))
        .await
        .map_err(|_| DiffError::DownstreamClosed)
}
