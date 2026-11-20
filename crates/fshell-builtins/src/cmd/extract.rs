// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::utils::resolve_user_path;
use fshell_archive::Limits;
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature, Value,
    ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

fn invalid(message: impl Into<String>, span: Option<Span>) -> Diagnostic {
    Diagnostic::for_code(ErrorCode::InvalidArgument, message.into()).maybe_with_span(span)
}

pub static EXTRACT: CommandSpec = CommandSpec {
    name: "extract",
    aliases: &[],
    summary: "Unpack an archive",
    description: "Extracts ARCHIVE (tar, optionally compressed, zip and the other formats \
        libarchive reads) into the current directory, or into the existing DIR `-C` names. \
        Nothing is written when an entry would land outside the destination, collide with \
        an existing path, or exceed the limits on total bytes and entry count.",
    signature: Signature {
        flags: &[
            Flag {
                id: "directory",
                short: Some('C'),
                long: Some("directory"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "DIR",
                    kind: ValueKind::Path,
                }),
                description: "Extract into DIR, which must exist",
            },
            Flag {
                id: "max-bytes",
                short: None,
                long: Some("max-bytes"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "N",
                    kind: ValueKind::Count,
                }),
                description: "Refuse an archive that unpacks to more than N bytes",
            },
            Flag {
                id: "max-entries",
                short: None,
                long: Some("max-entries"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "N",
                    kind: ValueKind::Count,
                }),
                description: "Refuse an archive with more than N entries",
            },
        ],
        positionals: &[Positional {
            name: "ARCHIVE",
            kind: ValueKind::Path,
            description: "The archive to unpack",
            required: true,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "extract release.tar.gz",
            explanation: "Unpack into the current directory.",
        },
        Example {
            input: "extract -C vendor --max-bytes 100000000 deps.zip",
            explanation: "Unpack into `vendor`, refusing more than 100 MB.",
        },
    ],
    related: &["hash"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

/// Extract one archive into the current directory or an existing destination.
/// The entire operation runs on the engine's blocking pool, so a failing decode
/// returns Err to the pipeline instead of reporting success from a detached task.
pub fn extract_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let defaults = Limits::default();
    let limits = Limits {
        max_bytes: args
            .int("max-bytes")
            .map_or(defaults.max_bytes, |n| u64::try_from(n).unwrap_or(u64::MAX)),
        max_entries: args.int("max-entries").map_or(defaults.max_entries, |n| {
            usize::try_from(n).unwrap_or(usize::MAX)
        }),
    };
    let archive = args
        .operand("ARCHIVE")
        .map(Val::to_text)
        .unwrap_or_default();
    let destination = args.text("directory").map(str::to_string);
    let raw_path = resolve_user_path(&archive, env);
    let archive_path = std::fs::canonicalize(&raw_path).map_err(|e| {
        Diagnostic::for_code(
            ErrorCode::IoError,
            format!("extract: cannot resolve archive {:?}: {e}", raw_path),
        )
        .maybe_with_span(span.clone())
    })?;
    env.enforce_capability("extract", CapAction::ReadFile(archive_path.clone()))?;
    let dest_path = destination
        .as_deref()
        .map_or_else(|| env.cwd(), |p| resolve_user_path(p, env));
    let dest_path = std::fs::canonicalize(&dest_path).map_err(|e| {
        Diagnostic::for_code(
            ErrorCode::IoError,
            format!("extract: cannot resolve destination {:?}: {e}", dest_path),
        )
        .maybe_with_span(span.clone())
    })?;
    env.enforce_capability("extract", CapAction::WriteDir(dest_path.clone()))?;
    env.track_read(archive_path.clone());

    let mut file = std::fs::File::open(&archive_path).map_err(|e| {
        Diagnostic::for_code(
            ErrorCode::IoError,
            format!("extract: cannot open {:?}: {e}", archive_path),
        )
        .maybe_with_span(span.clone())
    })?;
    if !file
        .metadata()
        .map_err(|e| Diagnostic::for_code(ErrorCode::IoError, e.to_string()))?
        .is_file()
    {
        return Err(invalid(
            format!("extract: {:?} is not a regular file", archive_path),
            span.clone(),
        ));
    }
    let count = fshell_archive::extract(
        &mut file,
        archive_path.file_name().unwrap_or_default(),
        &dest_path,
        limits,
    )
    .map_err(|error| {
        let (code, help) = match &error {
            fshell_archive::ExtractError::Unsafe(_) => (
                ErrorCode::ArchiveUnsafe,
                "The archive contains an entry that would be written outside the destination, so nothing from it is extracted.",
            ),
            fshell_archive::ExtractError::Limit(_) => (
                ErrorCode::ArchiveLimit,
                "The archive exceeds the extraction limits; raise --max-bytes or --max-entries, or leave it unextracted.",
            ),
            fshell_archive::ExtractError::Conflict(_) => (
                ErrorCode::ArchiveConflict,
                "An entry collides with a path that already exists; extract into an empty directory.",
            ),
            fshell_archive::ExtractError::Archive(_) | fshell_archive::ExtractError::Io(_) => (
                ErrorCode::IoError,
                "The archive could not be read or written; check that it is a supported, intact archive.",
            ),
        };
        Diagnostic::for_code(code, format!("extract: {error}"))
            .with_help(help)
            .maybe_with_span(span)
    })?;
    let _ = tx.blocking_send(PipelinePayload::Data(Arc::new(Val::String(format!(
        "Extracted {count} entries from {} into {}",
        archive_path.display(),
        dest_path.display(),
    )))));
    Ok(())
}
