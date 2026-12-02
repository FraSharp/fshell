// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `string`: text operations in fish's grammar. The operation's own operand
//! comes first and the strings after it; without strings, each record of the
//! input is one, and bytes from an external command are read as lines.

use fshell_core::Val;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, diagnostic::ErrorCode};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature, Value,
    ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

const STRINGS: Positional = Positional {
    name: "STRING",
    kind: ValueKind::Any,
    description: "A string, or a list of them, to operate on; without any, each record of the input",
    required: false,
};

const fn operation(
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    operand: &'static [Positional],
    examples: &'static [Example],
) -> CommandSpec {
    CommandSpec {
        name,
        aliases,
        summary,
        description: summary,
        notes: "",
        signature: Signature {
            positionals: operand,
            rest: Some(STRINGS),
            ..Signature::NONE
        },
        examples,
        related: &[],
        contract: Contract::NONE,
    }
}

const fn operand(name: &'static str, description: &'static str) -> [Positional; 1] {
    [Positional {
        name,
        kind: ValueKind::Text,
        description,
        required: true,
    }]
}

const SEPARATOR: [Positional; 1] = operand("SEPARATOR", "Where to split");
const NEEDLE: [Positional; 1] = operand("NEEDLE", "The text to look for");
const PREFIX: [Positional; 1] = operand("PREFIX", "The text each string should start with");
const SUFFIX: [Positional; 1] = operand("SUFFIX", "The text each string should end with");

const NUMBER: Value = Value {
    name: "N",
    kind: ValueKind::Int,
};

pub static STRING: CommandSpec = CommandSpec {
    name: "string",
    aliases: &[],
    summary: "Transform and test text",
    description: "Each operation takes its own operand first, then the strings to operate on, \
        each element of a list being one; with no strings it operates on each record of the \
        input, and on each line of the bytes an external command writes. It emits one result \
        per string.",
    notes: "",
    signature: Signature {
        subcommands: &[
            operation(
                "split",
                &[],
                "Split each string at SEPARATOR into a list",
                &SEPARATOR,
                &[Example {
                    input: "string split , 'a,b,c'",
                    explanation: "The list `[\"a\", \"b\", \"c\"]`.",
                }],
            ),
            operation("trim", &[], "Remove surrounding whitespace", &[], &[]),
            operation("upper", &[], "Uppercase each string", &[], &[]),
            operation("lower", &[], "Lowercase each string", &[], &[]),
            operation(
                "length",
                &["len"],
                "The number of characters in each string",
                &[],
                &[],
            ),
            operation(
                "contains",
                &[],
                "Whether each string contains NEEDLE",
                &NEEDLE,
                &[],
            ),
            operation(
                "starts-with",
                &[],
                "Whether each string starts with PREFIX",
                &PREFIX,
                &[],
            ),
            operation(
                "ends-with",
                &[],
                "Whether each string ends with SUFFIX",
                &SUFFIX,
                &[],
            ),
            CommandSpec {
                name: "sub",
                aliases: &["substring"],
                summary: "Part of each string",
                description: "The characters from `--start` (1 is the first, -1 the last) for \
                    `--length` characters, or to the end.",
                notes: "",
                signature: Signature {
                    flags: &[
                        Flag {
                            id: "start",
                            short: Some('s'),
                            long: Some("start"),
                            aliases: &[],
                            value: FlagValue::Required(NUMBER),
                            description: "The first character, from 1, or from -1 at the end",
                        },
                        Flag {
                            id: "length",
                            short: Some('l'),
                            long: Some("length"),
                            aliases: &[],
                            value: FlagValue::Required(Value {
                                name: "N",
                                kind: ValueKind::Count,
                            }),
                            description: "How many characters; to the end unless given",
                        },
                    ],
                    rest: Some(STRINGS),
                    ..Signature::NONE
                },
                examples: &[Example {
                    input: "string sub -s 2 -l 3 abcdef",
                    explanation: "`bcd`.",
                }],
                related: &[],
                contract: Contract::NONE,
            },
        ],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "string upper hello",
            explanation: "`HELLO`.",
        },
        Example {
            input: "ls | map name | string ends-with .rs",
            explanation: "Whether each name ends in `.rs`.",
        },
        Example {
            input: "cat names.txt | string trim",
            explanation: "Each line without surrounding whitespace.",
        },
    ],
    related: &["replace"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub async fn string_builtin(
    input: Option<PipeStream>,
    args: Arguments,
    _env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let Some(operation) = args.subcommand() else {
        return Err(Diagnostic::for_code(
            ErrorCode::MissingArgument,
            "string: name an operation: split, trim, upper, lower, length, contains, starts-with, ends-with or sub",
        )
        .maybe_with_span(span));
    };
    let takes_operand = !operation.spec().signature.positionals.is_empty();
    let operand = if takes_operand {
        operation
            .operands()
            .first()
            .map(Val::to_text)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let transform: Box<dyn Fn(&str) -> Val + Send> = match operation.spec().name {
        "split" => Box::new(move |text| {
            Val::List(
                text.split(operand.as_str())
                    .map(|part| Val::String(part.to_string()))
                    .collect(),
            )
        }),
        "trim" => Box::new(|text| Val::String(text.trim().to_string())),
        "upper" => Box::new(|text| Val::String(text.to_uppercase())),
        "lower" => Box::new(|text| Val::String(text.to_lowercase())),
        "length" => {
            Box::new(|text| Val::Int(i64::try_from(text.chars().count()).unwrap_or(i64::MAX)))
        }
        "contains" => Box::new(move |text| Val::Bool(text.contains(operand.as_str()))),
        "starts-with" => Box::new(move |text| Val::Bool(text.starts_with(operand.as_str()))),
        "ends-with" => Box::new(move |text| Val::Bool(text.ends_with(operand.as_str()))),
        _ => {
            let start = operation.int("start").unwrap_or(1);
            if start == 0 {
                return Err(Diagnostic::for_code(
                    ErrorCode::InvalidArgument,
                    "string sub: `--start` counts from 1, or from -1 at the end",
                )
                .maybe_with_span(span));
            }
            let length = operation
                .int("length")
                .map(|n| usize::try_from(n).unwrap_or(usize::MAX));
            Box::new(move |text| Val::String(substring(text, start, length)))
        }
    };

    let strings: Vec<String> = operation
        .rest()
        .iter()
        .flat_map(|value| match value {
            Val::List(items) => items.iter().map(Val::to_text).collect(),
            value => vec![value.to_text()],
        })
        .collect();
    let send = |value: Val| tx.send(PipelinePayload::Data(Arc::new(value)));
    if !strings.is_empty() {
        for text in &strings {
            if send(transform(text)).await.is_err() {
                break;
            }
        }
        return Ok(());
    }
    let Some(mut input) = input else {
        return Ok(());
    };
    let mut pending: Vec<u8> = Vec::new();
    while let Some(payload) = input.recv().await {
        let texts = match payload {
            PipelinePayload::Data(value) => vec![value.to_text()],
            PipelinePayload::Bytes(bytes) => {
                pending.extend_from_slice(&bytes);
                complete_lines(&mut pending)
            }
            control @ PipelinePayload::Control(_) => {
                let _ = tx.send(control).await;
                continue;
            }
        };
        for text in texts {
            if send(transform(&text)).await.is_err() {
                return Ok(());
            }
        }
    }
    if !pending.is_empty() {
        let last = String::from_utf8_lossy(&pending).into_owned();
        let _ = send(transform(&last)).await;
    }
    Ok(())
}

/// The lines `pending` completes, removed from it; a partial line stays.
fn complete_lines(pending: &mut Vec<u8>) -> Vec<String> {
    let Some(end) = pending.iter().rposition(|&byte| byte == b'\n') else {
        return Vec::new();
    };
    let complete: Vec<u8> = pending.drain(..=end).collect();
    complete[..complete.len() - 1]
        .split(|&byte| byte == b'\n')
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect()
}

/// The characters of `text` from `start` (1-based, negative from the end)
/// for `length` characters, or to the end.
fn substring(text: &str, start: i64, length: Option<usize>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let count = i64::try_from(chars.len()).unwrap_or(i64::MAX);
    let first = if start > 0 {
        start - 1
    } else {
        (count + start).max(0)
    };
    let first = usize::try_from(first)
        .unwrap_or(usize::MAX)
        .min(chars.len());
    let last = length.map_or(chars.len(), |length| {
        first.saturating_add(length).min(chars.len())
    });
    chars[first..last].iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substring_counts_from_one_or_from_the_end() {
        assert_eq!(substring("abcdef", 2, Some(3)), "bcd");
        assert_eq!(substring("abcdef", 1, None), "abcdef");
        assert_eq!(substring("abcdef", -2, None), "ef");
        assert_eq!(substring("abcdef", -10, Some(2)), "ab");
        assert_eq!(substring("abcdef", 9, None), "");
        assert_eq!(substring("héllo", 2, Some(2)), "él");
    }

    #[test]
    fn bytes_become_lines_as_they_complete() {
        let mut pending = b"one\ntw".to_vec();
        assert_eq!(complete_lines(&mut pending), vec!["one"]);
        pending.extend_from_slice(b"o\nthree\n");
        assert_eq!(complete_lines(&mut pending), vec!["two", "three"]);
        assert!(pending.is_empty());
    }
}
