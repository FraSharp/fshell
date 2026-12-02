// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Positional, Signature, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;
use ustr::ustr;

pub static FILES: CommandSpec = CommandSpec {
    name: "files",
    aliases: &[],
    summary: "Walk a directory tree as records",
    description: "Emits a record for every entry under DIRECTORY, the current one by \
        default, descending up to 20 levels and leaving out entries whose names \
        begin with `.` and everything beneath them. Each record has the entry's \
        `name`, `path`, `extension`, `type` (`file`, `dir` or `other`), `size` \
        and `last_modified`.",
    notes: "",
    signature: Signature {
        positionals: &[Positional {
            name: "DIRECTORY",
            kind: ValueKind::Path,
            description: "",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "files src | filter extension == \"rs\" | map path size",
        explanation: "Every Rust source under src, with its size.",
    }],
    related: &["ls", "ff"],
    contract: Contract {
        query: true,
        word_arguments: true,
        schema: Some(crate::schema::files_schema),
        ..Contract::NONE
    },
};

pub fn files_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let path_str = args
        .operand("DIRECTORY")
        .map_or_else(|| ".".to_string(), Val::to_text);

    let path = crate::utils::resolve_user_path(&path_str, env);
    let path = std::fs::canonicalize(&path).unwrap_or(path);

    env.enforce_capability("files", CapAction::ReadDir(path.clone()))?;
    env.track_read(path.clone());

    let env_clone = env.clone();
    tokio::spawn(async move {
        let _ = scan_dir(path, &tx, &env_clone).await;
    });

    Ok(())
}

async fn scan_dir(
    start_path: std::path::PathBuf,
    tx: &PipeSender,
    env: &Env,
) -> Result<(), Diagnostic> {
    let mut stack = vec![(start_path, 0)];

    while let Some((path, depth)) = stack.pop() {
        if depth > 20 {
            continue;
        }

        // Enforce ReadDir capability for the directory being scanned
        if env
            .enforce_capability("files", CapAction::ReadDir(path.clone()))
            .is_err()
        {
            continue;
        }

        let mut entries = match tokio::fs::read_dir(&path).await {
            Ok(e) => e,
            Err(_) => continue,
        };

        let mut subdirs = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let metadata = match entry.metadata().await {
                Ok(m) => m,
                Err(_) => continue,
            };

            let entry_path = entry.path();
            let name = entry_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();

            // Skip hidden files and directories
            if name.starts_with('.') {
                continue;
            }

            let extension = entry_path
                .extension()
                .map(|e| e.to_string_lossy().to_string())
                .unwrap_or_default();

            let file_type = if metadata.is_dir() {
                "dir"
            } else if metadata.is_file() {
                "file"
            } else {
                "other"
            };

            let mut map = fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            map.insert(ustr("name"), Val::String(name.clone()));
            map.insert(
                ustr("path"),
                Val::String(entry_path.to_string_lossy().to_string()),
            );
            map.insert(ustr("extension"), Val::String(extension));
            map.insert(ustr("type"), Val::String(file_type.to_string()));
            map.insert(
                ustr("size"),
                Val::Int(crate::utils::saturating_i64(metadata.len())),
            );

            let modified = metadata
                .modified()
                .map_or(Val::Null, |time| Val::DateTime(time.into()));
            map.insert(ustr("last_modified"), modified);

            if tx
                .send(PipelinePayload::Data(Arc::new(Val::Map(map))))
                .await
                .is_err()
            {
                return Ok(());
            }

            if metadata.is_dir() {
                subdirs.push(entry_path);
            }
        }

        // Push subdirectories onto stack in reverse order to maintain DFS traversal ordering
        for sd in subdirs.into_iter().rev() {
            stack.push((sd, depth + 1));
        }
    }

    Ok(())
}
