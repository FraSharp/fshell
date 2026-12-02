// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The `lint` command: source checks that run without executing the source.

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Positional, Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

pub static LINT: CommandSpec = CommandSpec {
    name: "lint",
    aliases: &[],
    summary: "Check shell source without running it",
    description: "Checks a file, or source text when the argument names no file, and \
        reports what would not run as written as advisory diagnostics. Nothing \
        is executed. A policy entry for a lint code decides whether its \
        diagnostic is shown, silenced or treated as a failure.",
    notes: include_str!("../../notes/lint.md"),
    signature: Signature {
        positionals: &[Positional {
            name: "SOURCE",
            kind: ValueKind::Text,
            description: "A file path, or source text when it names no file",
            required: true,
        }],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "lint script.fsh",
        explanation: "Report what in script.fsh would not run as written.",
    }],
    related: &[],
    contract: Contract::NONE,
};

pub async fn lint_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let spelled = args
        .operand("SOURCE")
        .map(Val::to_text)
        .ok_or_else(|| Diagnostic::missing_argument("lint", "SOURCE", span.clone()))?;
    let path = env.resolve_path(&spelled);
    let (source, origin) = if path.is_file() {
        let source = std::fs::read_to_string(&path).map_err(|error| {
            Diagnostic::for_code(
                ErrorCode::IoError,
                format!("lint: cannot read {spelled}: {error}"),
            )
            .maybe_with_span(span.clone())
        })?;
        (source, path.to_string_lossy().into_owned())
    } else {
        (spelled, "<argument>".to_string())
    };
    let diagnostics = fshell_core::linter::lint(&source, &origin);
    if diagnostics.is_empty() {
        let _ = tx
            .send(PipelinePayload::Data(Arc::new(Val::String(
                "No issues found".to_string(),
            ))))
            .await;
        return Ok(());
    }
    for diagnostic in diagnostics {
        let payload = PipelinePayload::diagnostic(diagnostic.clone());
        env.record_stage_failure(diagnostic);
        let _ = tx.send(payload).await;
    }
    Ok(())
}
