// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `grep` argument parsing, shared by the command and its specification.

use super::{Config, GREP, Mode};
use crate::search_output::utility_error;
use fshell_core::{Diagnostic, ErrorCode, Val};
use fshell_engine::Env;
use fshell_engine::command::{Arguments, Flag, FlagValue, Value, ValueKind};
use fshell_search::content::{BinaryPolicy, MatchOptions, ScanOptions};
use std::path::PathBuf;

pub(super) fn parse_config(args: &Arguments, env: &Env) -> Result<Config, Diagnostic> {
    let count = |id| args.int(id).and_then(|n| usize::try_from(n).ok());
    let context = count("context");
    let mut scan = ScanOptions {
        invert: args.flag("invert"),
        max_matches: args.int("max-count").and_then(|n| u64::try_from(n).ok()),
        before: count("before").or(context).unwrap_or_default(),
        after: count("after").or(context).unwrap_or_default(),
        encoding: args.text("encoding").map(str::to_string),
        ..ScanOptions::default()
    };
    if args.flag("text") {
        scan.binary = BinaryPolicy::Text;
    }
    let mode = match args.text("mode") {
        Some("count") => Mode::Count,
        Some("quiet") => Mode::Quiet,
        Some("matching") => Mode::FilesWithMatches,
        Some("unmatched") => Mode::FilesWithoutMatches,
        _ => Mode::Lines,
    };
    scan.quiet = matches!(mode, Mode::Quiet | Mode::FilesWithMatches);
    scan.count_only = mode != Mode::Lines;

    let mut patterns: Vec<String> = args.values("regexp").iter().map(Val::to_text).collect();
    let mut operands: Vec<String> = args.operands().iter().map(Val::to_text).collect();
    if patterns.is_empty() {
        if operands.is_empty() {
            return Err(Diagnostic::for_code(
                ErrorCode::MissingArgument,
                "grep: missing operand PATTERN",
            )
            .with_help(format!("usage: {}", GREP.synopsis())));
        }
        patterns.push(operands.remove(0));
    }
    let stdin = args.flag("stdin");
    if stdin && !operands.is_empty() {
        return Err(utility_error(
            "grep",
            "--stdin cannot be combined with file paths",
        ));
    }
    Ok(Config {
        patterns,
        matching: MatchOptions {
            fixed: args.flag("fixed"),
            ignore_case: args.flag("ignore-case"),
            word: args.flag("word"),
            whole_line: args.flag("line"),
        },
        scan,
        paths: operands.iter().map(|path| env.resolve_path(path)).collect(),
        labels: operands.iter().map(PathBuf::from).collect(),
        recursive: args.flag("recursive") || args.flag("dereference-recursive"),
        stdin,
        follow_links: args.flag("dereference-recursive"),
        hidden: args.flag("hidden"),
        ignore: !args.flag("no-ignore"),
        threads: count("threads")
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(8))),
        sorted: args.flag("sort"),
        mode,
        number: args.flag("line-number"),
        filename: args.text("filename").map(|shown| shown == "with"),
        structured: args.flag("structured"),
        text_output: args.flag("text-output"),
    })
}

pub(super) const fn value(name: &'static str, kind: ValueKind) -> FlagValue {
    FlagValue::Required(Value { name, kind })
}

pub(super) const fn option(
    id: &'static str,
    short: Option<char>,
    long: &'static str,
    value: FlagValue,
    description: &'static str,
) -> Flag {
    Flag {
        id,
        short,
        long: Some(long),
        aliases: &[],
        value,
        description,
    }
}

pub(super) fn positive(value: &Val) -> Option<Val> {
    match ValueKind::Count.convert(value)? {
        Val::Int(0) => None,
        count => Some(count),
    }
}
