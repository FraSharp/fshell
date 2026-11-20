// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `hash FILE...`: the fhash digest of each file's bytes. A stream is the
//! `hash` pipeline stage's.

use crate::utils::{check_read_file, resolve_user_path};
use fshell_core::diagnostic::{ErrorCode, FailureClass, os_message};
use fshell_core::span::Span;
use fshell_core::{Diagnostic, FxIndexMap, MAX_HASH_XOF_OUTPUT_BYTES, Val};
use fshell_engine::command::{
    Arguments, Choice, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature,
    Value, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_hash::{Hasher, Mode};
use std::sync::Arc;
use tokio::io::AsyncReadExt;
use ustr::ustr;

const CMD: &str = "hash";
const DEFAULT_XOF_BYTES: usize = 32;

const ALGORITHMS: &[Choice] = &[
    Choice {
        value: "256",
        aliases: &[],
        description: "fhash-256, 32 bytes",
    },
    Choice {
        value: "512",
        aliases: &[],
        description: "fhash-512, 64 bytes",
    },
    Choice {
        value: "xof",
        aliases: &[],
        description: "fhash's extendable output, as many bytes as `--length` asks",
    },
];

pub static HASH: CommandSpec = CommandSpec {
    name: CMD,
    aliases: &[],
    summary: "Compute the fhash digest of files",
    description: "Emits one record per FILE: its `path` and, in lowercase hexadecimal, the \
        digest of its bytes as `_hash`, the field the `hash` pipeline stage gives a stream's \
        digest. A file that cannot be read is reported and the rest are still digested. To \
        digest a stream, or each record of one, pipe it into the `hash` stage.",
    signature: Signature {
        flags: &[
            Flag {
                id: "algorithm",
                short: Some('a'),
                long: Some("algorithm"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "ALGORITHM",
                    kind: ValueKind::Choice(ALGORITHMS),
                }),
                description: "The digest to compute; 256 unless given",
            },
            Flag {
                id: "length",
                short: Some('o'),
                long: Some("length"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "BYTES",
                    kind: ValueKind::Count,
                }),
                description: "With `-a xof`, the output length in bytes; 32 unless given",
            },
        ],
        rest: Some(Positional {
            name: "FILE",
            kind: ValueKind::Path,
            description: "A file to digest",
            required: true,
        }),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "hash Cargo.lock",
            explanation: "The fhash-256 digest of the file, as a `path`/`_hash` record.",
        },
        Example {
            input: "hash -a xof -o 64 key.bin",
            explanation: "64 bytes of extendable output over the file's bytes.",
        },
        Example {
            input: "cat archive.tar | hash",
            explanation: "The stage: one digest of the whole stream.",
        },
    ],
    related: &["cat", "files"],
    contract: Contract {
        query: true,
        word_arguments: true,
        schema: Some(crate::schema::hash_schema),
        ..Contract::NONE
    },
};

pub fn hash_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let invalid = |message: String| {
        Diagnostic::for_code(ErrorCode::InvalidArgument, format!("{CMD}: {message}"))
            .maybe_with_span(span.clone())
    };
    let length = args
        .int("length")
        .map(|length| usize::try_from(length).unwrap_or(usize::MAX));
    let mode = match (args.text("algorithm").unwrap_or("256"), length) {
        ("xof", length) => {
            let length = length.unwrap_or(DEFAULT_XOF_BYTES);
            if length > MAX_HASH_XOF_OUTPUT_BYTES {
                return Err(invalid(format!(
                    "the output length is at most {MAX_HASH_XOF_OUTPUT_BYTES} bytes"
                )));
            }
            Mode::Xof(length)
        }
        (_, Some(_)) => {
            return Err(invalid(
                "`--length` sets the output of `-a xof` only".to_string(),
            ));
        }
        ("512", None) => Mode::Fhash512,
        _ => Mode::Fhash256,
    };
    let files: Vec<String> = args.rest().iter().map(Val::to_text).collect();
    let env = env.clone();
    tokio::spawn(async move { digest_files(&files, mode, &env, &tx).await });
    Ok(())
}

async fn digest_files(files: &[String], mode: Mode, env: &Env, tx: &PipeSender) {
    for file in files {
        let path = resolve_user_path(file, env);
        if let Err(denied) = check_read_file(env, CMD, path.clone()) {
            let abort = matches!(env.classify(&denied).class, FailureClass::Engine);
            let _ = tx.send(PipelinePayload::diagnostic(denied)).await;
            if abort {
                return;
            }
            continue;
        }
        match digest_file(&path, mode).await {
            Ok(hex) => {
                let mut record = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
                record.insert(ustr("path"), Val::String(file.clone()));
                record.insert(ustr("_hash"), Val::String(hex));
                if tx
                    .send(PipelinePayload::Data(Arc::new(Val::Map(record))))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Err(error) => {
                let code = if error.kind() == std::io::ErrorKind::IsADirectory {
                    ErrorCode::IsDirectory
                } else {
                    ErrorCode::FileNotFound
                };
                let failure = env.record_command_failure(Diagnostic::for_code(
                    code,
                    format!("{CMD}: {file}: {}", os_message(&error)),
                ));
                let _ = tx.send(PipelinePayload::diagnostic(failure)).await;
            }
        }
    }
}

async fn digest_file(path: &std::path::Path, mode: Mode) -> std::io::Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Hasher::new(mode);
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            return Ok(fshell_hash::hex::encode(&hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}
