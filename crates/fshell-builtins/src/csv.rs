// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::ShellError;
use fshell_core::Val;
use fshell_engine::command::{Arguments, CommandSpec, Contract, Example, Signature};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use miette::SourceSpan;
use std::sync::Arc;
use ustr::ustr;

pub static CSV: CommandSpec = CommandSpec {
    name: "csv",
    aliases: &[],
    summary: "Parse CSV text into records",
    description: "Reads each text input as CSV: the first line names the fields and \
        every later non-empty line becomes a record of them.",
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
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let Some(mut rx) = in_rx else {
        return Ok(());
    };
    tokio::spawn(async move {
        let mut reader = Reader::default();
        while let Some(payload) = rx.recv().await {
            let records = match payload {
                PipelinePayload::Data(value) => reader.text(&value.to_text()),
                PipelinePayload::Bytes(bytes) => reader.bytes(&bytes),
                PipelinePayload::Structured(_) => Vec::new(),
            };
            for record in records {
                if tx
                    .send(PipelinePayload::Data(Arc::new(record)))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
        if let Some(record) = reader.finish() {
            let _ = tx.send(PipelinePayload::Data(Arc::new(record))).await;
        }
    });
    Ok(())
}

/// One CSV document read across a stream: its first line names the fields,
/// whichever payload it arrives in, and a line split between byte chunks is
/// joined before it is read.
#[derive(Default)]
struct Reader {
    headers: Option<Vec<String>>,
    partial: Vec<u8>,
}

impl Reader {
    fn text(&mut self, text: &str) -> Vec<Val> {
        text.lines().filter_map(|line| self.line(line)).collect()
    }

    fn bytes(&mut self, bytes: &[u8]) -> Vec<Val> {
        self.partial.extend_from_slice(bytes);
        let Some(end) = self.partial.iter().rposition(|&b| b == b'\n') else {
            return Vec::new();
        };
        let complete: Vec<u8> = self.partial.drain(..=end).collect();
        self.text(&String::from_utf8_lossy(&complete))
    }

    fn finish(&mut self) -> Option<Val> {
        let rest = std::mem::take(&mut self.partial);
        self.line(&String::from_utf8_lossy(&rest))
    }

    fn line(&mut self, line: &str) -> Option<Val> {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            return None;
        }
        let Some(headers) = &self.headers else {
            self.headers = Some(line.split(',').map(|h| h.trim().to_string()).collect());
            return None;
        };
        let values: Vec<&str> = line.split(',').map(|v| v.trim()).collect();
        let mut map = fshell_core::FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        for (i, header) in headers.iter().enumerate() {
            map.insert(ustr(header), parse_csv_value(values.get(i).unwrap_or(&"")));
        }
        Some(Val::Map(map))
    }
}

fn parse_csv_value(value: &str) -> Val {
    // Try to parse as number
    if let Ok(i) = value.parse::<i64>() {
        return Val::Int(i);
    }
    if let Ok(f) = value.parse::<f64>() {
        return Val::Float(f);
    }

    // Try to parse as boolean
    match value.to_lowercase().as_str() {
        "true" => return Val::Bool(true),
        "false" => return Val::Bool(false),
        _ => {}
    }

    // Try to parse as null
    if value.to_lowercase() == "null" || value.is_empty() {
        return Val::Null;
    }

    // Default to string
    Val::String(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(record: &Val, name: &str) -> Option<Val> {
        match record {
            Val::Map(map) => map.get(&ustr(name)).cloned(),
            _ => None,
        }
    }

    #[test]
    fn the_header_is_read_once_across_payloads() {
        let mut reader = Reader::default();
        assert!(reader.text("n,age").is_empty());
        let rows = reader.text("x,40");
        assert_eq!(rows.len(), 1);
        assert_eq!(field(&rows[0], "age"), Some(Val::Int(40)));
        assert_eq!(reader.text("y,7\nz,8").len(), 2);
    }

    #[test]
    fn a_line_split_between_byte_chunks_is_joined() {
        let mut reader = Reader::default();
        assert!(reader.bytes(b"n,age\r\nx,4").is_empty());
        let rows = reader.bytes(b"0\ny,");
        assert_eq!(field(&rows[0], "age"), Some(Val::Int(40)));
        let last = reader.finish();
        assert_eq!(
            last.as_ref().and_then(|r| field(r, "n")),
            Some(Val::String("y".into()))
        );
        assert_eq!(last.and_then(|r| field(&r, "age")), Some(Val::Null));
    }
}
