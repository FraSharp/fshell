// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `explore`: browse records in the table inspector.
//!
//! Every session has the command. Where a person is at a terminal, the shell
//! has installed the inspector it opens (`Env::table_inspector`, which
//! `fshell-repl` provides); anywhere else the stage is transparent, passing on
//! what it receives.

use fshell_core::span::Span;
use fshell_core::{Diagnostic, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature, Value,
    ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

pub static EXPLORE: CommandSpec = CommandSpec {
    name: "explore",
    aliases: &["inspect"],
    summary: "Browse records in the table inspector",
    description: "Opens the records it receives, from the input or as list operands, in the \
        interactive table inspector at a terminal. Anywhere else the stage is transparent: \
        what it receives goes on unchanged, so `ls | explore` writes what `ls` writes when no \
        inspector opens, and a byte stream, which carries no records to browse, passes \
        through it as it is. Sorting, filtering and hiding columns there builds a pipeline, \
        and `p` puts the command line that runs it on the next prompt in place of `explore`.",
    notes: "",
    signature: Signature {
        flags: &[Flag {
            id: "title",
            short: Some('t'),
            long: Some("title"),
            aliases: &[],
            value: FlagValue::Required(Value {
                name: "TITLE",
                kind: ValueKind::Text,
            }),
            description: "The inspector's title; Pipeline unless given",
        }],
        rest: Some(Positional {
            name: "RECORDS",
            kind: ValueKind::Any,
            description: "Records to browse, as well as the input's",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "ls | explore",
        explanation: "Browse the listing; `p` on leaving writes the pipeline it built.",
    }],
    related: &["out", "chart"],
    contract: Contract {
        input: fshell_engine::InputPreference::Either,
        ..Contract::NONE
    },
};

pub async fn explore_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let Some(inspect) = env.table_inspector() else {
        // No inspector opens, so the stage is transparent: its records go on
        // as they arrived, and the pipeline writes exactly what it writes
        // without it.
        for record in args.rest() {
            let records: &[Val] = match record {
                Val::List(list) => list,
                other => std::slice::from_ref(other),
            };
            for record in records {
                if tx
                    .send(PipelinePayload::Data(Arc::new(record.clone())))
                    .await
                    .is_err()
                {
                    return Ok(());
                }
            }
        }
        if let Some(mut rx) = in_rx {
            while let Some(payload) = rx.recv().await {
                if tx.send(payload).await.is_err() {
                    break;
                }
            }
        }
        return Ok(());
    };

    let title = args.text("title").unwrap_or("Pipeline").to_string();
    let mut items = Vec::new();
    for arg in args.rest() {
        match arg {
            Val::List(list) => items.extend(list.iter().cloned()),
            other => items.push(other.clone()),
        }
    }

    let mut kept_bytes = false;
    if let Some(mut rx) = in_rx {
        while let Some(payload) = rx.recv().await {
            match payload {
                PipelinePayload::Data(v) => match v.as_ref() {
                    Val::List(l) => items.extend(l.clone()),
                    other => items.push(other.clone()),
                },
                PipelinePayload::Bytes(bytes) => {
                    kept_bytes = true;
                    let _ = tx.send(PipelinePayload::Bytes(bytes)).await;
                }
                PipelinePayload::Control(data) => {
                    let _ = tx.send(PipelinePayload::Control(data)).await;
                }
            }
        }
    }

    if items.is_empty() {
        if !kept_bytes {
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::String(
                    "(no items to explore)".to_string(),
                ))))
                .await;
        }
        return Ok(());
    }

    let inspecting = env.clone();
    tokio::task::spawn_blocking(move || inspect(items, &title, &inspecting, span.as_ref()))
        .await
        .map_err(|e| format!("explore: inspector task failed: {e}"))?;
    Ok(())
}
