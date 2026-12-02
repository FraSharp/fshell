// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::span::Span;
use fshell_engine::command::{Arguments, CommandSpec, Contract, Example, Signature};
use fshell_engine::csv::Decoder;
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

pub static CSV: CommandSpec = CommandSpec {
    name: "csv",
    aliases: &[],
    summary: "Parse CSV text into records",
    description: "Reads its input as one CSV document, decoded as `@csv` decodes one: \
        the first record names the fields and every later record becomes a record of them.",
    notes: "",
    signature: Signature::NONE,
    examples: &[Example {
        input: "cat people.csv | csv | filter age > 30",
        explanation: "The rows whose age is over 30.",
    }],
    related: &["json"],
    contract: Contract::NONE,
};

pub fn csv_builtin(
    in_rx: Option<PipeStream>,
    _args: Arguments,
    _env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let Some(mut rx) = in_rx else {
        return Ok(());
    };
    tokio::spawn(async move {
        let mut decoder = Decoder::default();
        while let Some(payload) = rx.recv().await {
            let records = match payload {
                PipelinePayload::Data(value) => decoder.line(&value.to_text()),
                PipelinePayload::Bytes(bytes) => decoder.bytes(&bytes),
                PipelinePayload::Control(_) => Vec::new(),
            };
            if !send(&tx, records).await {
                return;
            }
        }
        let _ = send(&tx, decoder.finish()).await;
    });
    Ok(())
}

/// Whether every record was delivered before the reader went away.
async fn send(tx: &PipeSender, records: Vec<Val>) -> bool {
    for record in records {
        if tx
            .send(PipelinePayload::Data(Arc::new(record)))
            .await
            .is_err()
        {
            return false;
        }
    }
    true
}
