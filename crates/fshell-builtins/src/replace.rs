// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::error::BuiltinError;
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, Positional, Signature, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;
use ustr::ustr;

pub static REPLACE: CommandSpec = CommandSpec {
    name: "replace",
    aliases: &[],
    summary: "Replace text in files",
    description: "Replaces every occurrence of OLD with NEW in the files the globs \
        after `in` match, or else in the files whose paths arrive on the input. \
        It emits a record per file it changed, or with `--dry-run` would change, \
        with the file's `path` and its number of `replacements`.",
    notes: "",
    signature: Signature {
        flags: &[Flag::switch(
            "dry-run",
            None,
            Some("dry-run"),
            "Report what would change without writing",
        )],
        positionals: &[
            Positional {
                name: "OLD",
                kind: ValueKind::Text,
                description: "The text to replace",
                required: true,
            },
            Positional {
                name: "NEW",
                kind: ValueKind::Text,
                description: "What replaces it",
                required: true,
            },
        ],
        rest: Some(Positional {
            name: "in GLOB",
            kind: ValueKind::Text,
            description: "`in` followed by the globs naming the files",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "replace old_name new_name in \"src/**/*.rs\"",
            explanation: "Rename an identifier across the Rust sources.",
        },
        Example {
            input: "ff --paths name = \"*.md\" | replace colour color --dry-run",
            explanation: "Preview a spelling change in every Markdown file.",
        },
    ],
    related: &["ff", "grep"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

/// The globs after `in`: none when the operands end at NEW, and `None`
/// when what follows NEW is not `in` and at least one glob.
fn globs(args: &Arguments) -> Option<Vec<String>> {
    match args.rest() {
        [] => Some(Vec::new()),
        [keyword, globs @ ..] if keyword.to_text() == "in" && !globs.is_empty() => {
            Some(globs.iter().map(Val::to_text).collect())
        }
        _ => None,
    }
}

pub async fn replace_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let text = |name| args.operand(name).map(Val::to_text).unwrap_or_default();
    let globs = globs(&args).ok_or_else(|| {
        Diagnostic::for_code(
            ErrorCode::InvalidArgument,
            "replace: the files follow `in`, as in `replace OLD NEW in GLOB`",
        )
        .with_help(format!("usage: {}", REPLACE.synopsis()))
        .maybe_with_span(span)
    })?;
    // Run in the caller's task so errors become the stage's exit status rather
    // than being printed while the stage reports success.
    run_replace(
        in_rx,
        &text("OLD"),
        &text("NEW"),
        &globs,
        args.flag("dry-run"),
        &env,
        tx,
    )
    .await
}

async fn run_replace(
    in_rx: Option<PipeStream>,
    old_text: &str,
    new_text: &str,
    globs: &[String],
    dry_run: bool,
    env: &Env,
    tx: PipeSender,
) -> Result<(), Diagnostic> {
    if !globs.is_empty() {
        // Expand globs and process files directly
        for glob in globs {
            process_glob(glob, old_text, new_text, dry_run, env, &tx).await?;
        }
    } else if let Some(mut rx) = in_rx {
        // Read paths from pipeline
        while let Some(payload) = rx.recv().await {
            let path = match payload {
                PipelinePayload::Data(data) => data.to_text().trim().to_string(),
                PipelinePayload::Bytes(_) => {
                    // Bytes payloads are dropped by this stage.
                    continue;
                }
                // A diagnostic in the input belongs to the upstream stage and
                // is forwarded on the same channel, not consumed here.
                PipelinePayload::Control(control) => {
                    let _ = tx.send(PipelinePayload::Control(control)).await;
                    continue;
                }
            };
            if path.is_empty() {
                continue;
            }
            process_file(&path, old_text, new_text, dry_run, env, &tx).await?;
        }
    } else {
        return Err(BuiltinError::MissingArgument {
            cmd: "replace".into(),
            description: "files to process: use 'in <glob>' or pipe file paths".into(),
            span: None,
        }
        .into());
    }

    Ok(())
}

/// Rewrite the files `pattern` names, as the shell expands a glob: a pattern
/// with no wildcard is the one file it names, and `**` is the only recursion.
async fn process_glob(
    pattern: &str,
    old_text: &str,
    new_text: &str,
    dry_run: bool,
    env: &Env,
    tx: &PipeSender,
) -> Result<(), Diagnostic> {
    let paths = if fshell_core::glob_utils::has_active_wildcard(pattern) {
        fshell_engine::glob::expand_pattern(pattern, env)?
            .into_iter()
            .filter(|path| env.resolve_path(path).is_file())
            .collect()
    } else {
        vec![pattern.to_string()]
    };
    for path in paths {
        process_file(&path, old_text, new_text, dry_run, env, tx).await?;
    }
    Ok(())
}

async fn process_file(
    path: &str,
    old_text: &str,
    new_text: &str,
    dry_run: bool,
    env: &Env,
    tx: &PipeSender,
) -> Result<(), Diagnostic> {
    let file_path = env.resolve_path(path);

    // Capability checks
    env.enforce_capability("replace", CapAction::ReadFile(file_path.clone()))?;
    env.track_read(file_path.clone());

    // Read the file
    let content = std::fs::read_to_string(&file_path).map_err(|e| {
        fshell_core::diagnostic::Diagnostic::from_io(format!("replace: {path}"), &e)
    })?;

    let count = content.matches(old_text).count();
    if count == 0 {
        return Ok(()); // no matches, skip
    }

    let new_content = content.replace(old_text, new_text);

    // Emit result
    let mut map = fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
    map.insert(ustr("path"), Val::String(path.to_string()));
    map.insert(ustr("replacements"), Val::Int(count as i64));
    if tx
        .send(PipelinePayload::Data(Arc::new(Val::Map(map))))
        .await
        .is_err()
    {
        return Ok(());
    }

    // Write back (unless dry run)
    if !dry_run {
        env.enforce_capability("replace", CapAction::WriteFile(file_path.clone()))?;
        std::fs::write(file_path, &new_content).map_err(|e| {
            fshell_core::diagnostic::Diagnostic::from_io(
                format!("replace: cannot write {path}"),
                &e,
            )
        })?;
    }

    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;

    fn parse(words: &[&str]) -> Arguments {
        let words: Vec<Val> = words.iter().map(|w| Val::String((*w).into())).collect();
        let invocation = REPLACE.parse(&words).ok();
        match invocation {
            Some(fshell_engine::command::Invocation::Run(args)) => Some(args),
            _ => None,
        }
        .unwrap()
    }

    #[test]
    fn the_globs_follow_in() {
        let args = parse(&["foo", "bar", "in", "*.txt", "--dry-run"]);
        assert_eq!(globs(&args), Some(vec!["*.txt".to_string()]));
        assert!(args.flag("dry-run"));
        assert_eq!(globs(&parse(&["foo", "bar"])), Some(vec![]));
        assert_eq!(globs(&parse(&["foo", "bar", "in"])), None);
        assert_eq!(globs(&parse(&["foo", "bar", "*.txt"])), None);
        assert!(REPLACE.parse(&[Val::String("only".into())]).is_err());
    }
}
