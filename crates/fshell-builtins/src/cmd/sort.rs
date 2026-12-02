// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Shadowing, Signature,
    Value, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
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

/// `-k 2`, `-k 2,3`, `-k 1.2`: a field position is the `sort` utility's; the
/// builtin's key names a record field, so an invocation that gives a position
/// must reach the utility it shares its name with.
fn positional_key(args: &Arguments) -> bool {
    args.text("key")
        .is_some_and(|key| key.starts_with(|c: char| c.is_ascii_digit()))
}

pub static SORT: CommandSpec = CommandSpec {
    name: "sort",
    aliases: &[],
    summary: "Sort pipeline items, or a list, by value or by a field",
    description: "Collects every item of the pipeline, or of the list given, and \
        returns them in ascending order. A record is compared by the field `-k` \
        names, and records with no field named are refused; anything else is \
        compared by its own value, so text is sorted line by line. Options it \
        does not implement (`-n`, `-t`) and file operands are the `sort` utility's. \
        With no option, `sort FIELD [asc|desc]` in a pipeline is the language's \
        own stage, which orders records by one field.",
    notes: "",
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
            input: "ls | sort size desc",
            explanation: "Entries from largest to smallest.",
        },
        Example {
            input: "sort -r ([3, 1, 2])",
            explanation: "The list in descending order.",
        },
        Example {
            input: "sort ([3, 1, 2])",
            explanation: "The list in ascending order.",
        },
    ],
    related: &["uniq", "head"],
    contract: Contract {
        input: fshell_engine::InputPreference::Records,
        shadows: Some(Shadowing {
            defers: Some(positional_key),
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
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let reverse = args.flag("reverse");
    let column = args.text("key").map(ustr::ustr);
    let direct_list = match args.operand("LIST") {
        Some(Val::List(items)) => Some(items.clone()),
        _ => None,
    };

    let sort_max_items = env.options.read().sort_max_items;

    let env_clone = env.clone();
    tokio::spawn(async move {
        let mut items = Vec::new();

        if let Some(mut rx) = in_rx {
            while let Some(payload) = rx.recv().await {
                if env_clone.job_control.cancellation.load(Ordering::Relaxed) {
                    break;
                }
                match payload {
                    PipelinePayload::Data(val_arc) => {
                        if items.len() >= sort_max_items {
                            let diag = Diagnostic::for_code(
                                ErrorCode::SortTooManyItems,
                                format!("sort: too many items (limit {})", sort_max_items),
                            );
                            env_clone.record_stage_failure(diag.clone());
                            let _ = tx.send(PipelinePayload::diagnostic(diag)).await;
                            // Drain remaining input to avoid back-pressure deadlock
                            while rx.recv().await.is_some() {}
                            return;
                        }
                        items.push(val_arc);
                    }
                    PipelinePayload::Bytes(_) => {
                        let diag = Diagnostic::for_code(
                            ErrorCode::PipelinePlan,
                            "sort: a byte stream reached a stage that reads records",
                        )
                        .with_help(
                            "This is a defect in the shell, not in the line; please report it.",
                        );
                        env_clone.record_stage_failure(diag.clone());
                        let _ = tx.send(PipelinePayload::diagnostic(diag)).await;
                        return;
                    }
                    PipelinePayload::Control(d) => {
                        if tx.send(PipelinePayload::Control(d)).await.is_err() {
                            return;
                        }
                    }
                }
            }
        } else if let Some(list) = direct_list {
            if list.len() > sort_max_items {
                let diag = Diagnostic::for_code(
                    ErrorCode::SortTooManyItems,
                    format!("sort: too many items (limit {})", sort_max_items),
                )
                .with_help(format!(
                    "Reduce input size or increase limit with `sort --max-items {}`",
                    sort_max_items
                ))
                .maybe_with_span(span);
                env_clone.record_stage_failure(diag.clone());
                let _ = tx.send(PipelinePayload::diagnostic(diag)).await;
                return;
            }
            items = list.into_iter().map(Arc::new).collect();
        }

        // A key names a field, so every item must be a record that carries
        // it: a line of text is not one, and a record without the field has
        // no place in the order.
        if let Some(column) = column {
            for item in &items {
                let Val::Map(map) = &**item else {
                    let diag = Diagnostic::for_code(
                        ErrorCode::NotARecord,
                        format!("sort: a {} value is not a record", item.type_name()),
                    )
                    .with_help(
                        "`sort -k` names a field, so its input must be records; \
                         parse text before it, e.g. `| @json`",
                    );
                    env_clone.record_stage_failure(diag.clone());
                    let _ = tx.send(PipelinePayload::diagnostic(diag)).await;
                    return;
                };
                if !map.contains_key(&column) {
                    let diag = fshell_engine::missing_field_diagnostic(column.as_str(), item, span);
                    env_clone.record_stage_failure(diag.clone());
                    let _ = tx.send(PipelinePayload::diagnostic(diag)).await;
                    return;
                }
            }
        } else if items.iter().any(|item| matches!(&**item, Val::Map(_))) {
            let diag = Diagnostic::for_code(
                ErrorCode::MissingArgument,
                "sort: records need a field to sort by",
            )
            .with_help("name it with `-k FIELD`, e.g. `sort -k size`");
            env_clone.record_stage_failure(diag.clone());
            let _ = tx.send(PipelinePayload::diagnostic(diag)).await;
            return;
        }

        // Perform the sort
        items.sort_by(|a, b| {
            let cmp = if let Some(column) = column {
                let val_a = match &**a {
                    Val::Map(map) => map.get(&column).unwrap_or(&Val::Null),
                    _ => &Val::Null,
                };
                let val_b = match &**b {
                    Val::Map(map) => map.get(&column).unwrap_or(&Val::Null),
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
    });

    Ok(())
}
