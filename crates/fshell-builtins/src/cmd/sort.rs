// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::ShellError;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Shadowing, Signature,
    Value, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use miette::SourceSpan;
use std::sync::Arc;
use std::sync::atomic::Ordering;

fn field_name(value: &Val) -> Option<Val> {
    matches!(value, Val::String(name) if !name.is_empty()).then(|| value.clone())
}

fn list(value: &Val) -> Option<Val> {
    matches!(value, Val::List(_)).then(|| value.clone())
}

/// With no list operand the builtin sorts its input; sorting files is the
/// utility's, which the signature leaves to it by admitting no file.
fn sorts_input(args: &Arguments) -> bool {
    args.operands().is_empty()
}

pub static SORT: CommandSpec = CommandSpec {
    name: "sort",
    aliases: &[],
    summary: "Sort pipeline items, or a list, by value or by a field",
    description: "Collects every item of the pipeline, or of the list given, and \
        returns them in ascending order. Records are compared by the field `-k` \
        names; text read as bytes is sorted line by line. Options it does not \
        implement (`-n`, `-t`) and file operands are the `sort` utility's.",
    signature: Signature {
        flags: &[
            Flag::switch("reverse", Some('r'), Some("reverse"), "Descending order"),
            Flag {
                id: "key",
                short: Some('k'),
                long: Some("key"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "FIELD",
                    kind: ValueKind::Custom {
                        expected: "a field name",
                        convert: field_name,
                    },
                }),
                description: "Compare records by this field",
            },
        ],
        positionals: &[Positional {
            name: "LIST",
            kind: ValueKind::Custom {
                expected: "a list",
                convert: list,
            },
            description: "Sort this list instead of the pipeline",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "ls | sort -k size -r",
            explanation: "Entries from largest to smallest.",
        },
        Example {
            input: "sort [3, 1, 2]",
            explanation: "The list in ascending order.",
        },
    ],
    related: &["uniq", "head"],
    contract: Contract {
        shadows: Some(Shadowing {
            reads_stdin: Some(sorts_input),
            ..Shadowing::NONE
        }),
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn sort_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let reverse = args.flag("reverse");
    let key = args.text("key").map(str::to_string);
    let direct_list = match args.operand("LIST") {
        Some(Val::List(items)) => Some(items.clone()),
        _ => None,
    };

    let sort_max_items = env.options.read().sort_max_items;

    let env_clone = env.clone();
    tokio::spawn(async move {
        let mut items = Vec::new();
        let mut byte_items: Vec<bytes::Bytes> = Vec::new();

        if let Some(mut rx) = in_rx {
            while let Some(payload) = rx.recv().await {
                if env_clone.job_control.cancellation.load(Ordering::Relaxed) {
                    break;
                }
                match payload {
                    PipelinePayload::Data(val_arc) => {
                        if items.len() + byte_items.len() >= sort_max_items {
                            env_clone.report_stage_error();
                            let _ = tx
                                .send(PipelinePayload::Structured(
                                    format!("sort: too many items (limit {})", sort_max_items)
                                        .into(),
                                ))
                                .await;
                            // Drain remaining input to avoid back-pressure deadlock
                            while rx.recv().await.is_some() {}
                            return;
                        }
                        items.push(val_arc);
                    }
                    PipelinePayload::Bytes(b) => {
                        // Sort raw byte streams line-by-line rather than
                        // silently dropping them.
                        byte_items.extend(crate::utils::split_byte_lines(&b));
                    }
                    PipelinePayload::Structured(d) => {
                        if tx.send(PipelinePayload::Structured(d)).await.is_err() {
                            return;
                        }
                    }
                }
            }
        } else if let Some(list) = direct_list {
            if list.len() > sort_max_items {
                env_clone.report_stage_error();
                let _ = tx
                    .send(PipelinePayload::Structured(
                        ShellError::new(
                            ErrorCode::SortTooManyItems,
                            format!("sort: too many items (limit {})", sort_max_items),
                        )
                        .with_help(format!(
                            "Reduce input size or increase limit with `sort --max-items {}`",
                            sort_max_items
                        ))
                        .maybe_with_span(span)
                        .into(),
                    ))
                    .await;
                return;
            }
            items = list.into_iter().map(Arc::new).collect();
        }

        // Perform the sort
        items.sort_by(|a, b| {
            let cmp = if let Some(ref col) = key {
                let val_a = match &**a {
                    Val::Map(map) => map.get(&ustr::ustr(col)).unwrap_or(&Val::Null),
                    _ => &Val::Null,
                };
                let val_b = match &**b {
                    Val::Map(map) => map.get(&ustr::ustr(col)).unwrap_or(&Val::Null),
                    _ => &Val::Null,
                };
                fshell_engine::cmp_vals(val_a, val_b)
            } else {
                fshell_engine::cmp_vals(a, b)
            };
            if reverse { cmp.reverse() } else { cmp }
        });

        // Send sorted items downstream
        for item in items {
            if env_clone.job_control.cancellation.load(Ordering::Relaxed) {
                break;
            }
            if tx.send(PipelinePayload::Data(item)).await.is_err() {
                break;
            }
        }

        // Raw byte lines sort lexicographically among themselves.
        byte_items.sort();
        if reverse {
            byte_items.reverse();
        }
        for line in byte_items {
            if env_clone.job_control.cancellation.load(Ordering::Relaxed) {
                break;
            }
            if tx.send(PipelinePayload::Bytes(line)).await.is_err() {
                break;
            }
        }
    });

    Ok(())
}
