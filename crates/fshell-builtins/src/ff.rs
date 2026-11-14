// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::search_output::{Output, byte_value, search_error, utility_error};
use chrono::{DateTime, Utc};
use fshell_core::{FxIndexMap, ShellError, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature, Value,
    ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream};
use fshell_search::{
    Control, SearchError,
    traversal::{Compare, EntrySink, FileEntry, FileKind, NamePredicate, TraversalPlan, walk_with},
};
use miette::SourceSpan;
#[cfg(any(feature = "replace", test))]
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use ustr::ustr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Records,
    Paths,
    Count,
}

struct Config {
    plan: TraversalPlan,
    mode: Mode,
    null: bool,
}

/// Synchronous registration deliberately puts this whole operation on the
/// engine blocking pool. Traversal workers are scoped and joined, not spawned
/// into detached Tokio tasks.
pub fn ff_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let config = config(&args, env).map_err(|e| utility_error("ff", e).maybe_with_span(span))?;
    let output = Output::new(env, tx);
    for path in &config.plan.roots {
        env.track_read(path.clone());
    }
    let count = Arc::new(AtomicU64::new(0));
    let terminal_paths = config.mode == Mode::Paths && env.is_last_stage && !env.is_captured;
    walk_with(
        &config.plan,
        output.hooks("ff"),
        Arc::new(Control::default()),
        || FinderSink {
            output: output.clone(),
            mode: config.mode,
            raw_paths: terminal_paths || config.null,
            delimiter: if config.null { b'\0' } else { b'\n' },
            buffer: Vec::with_capacity(64 * 1024),
            count: count.clone(),
        },
    )
    .map_err(|e| search_error("ff", e).maybe_with_span(span))?;
    if config.mode == Mode::Count {
        output.data(Val::Int(count.load(Ordering::Relaxed) as i64));
    }
    Ok(())
}

struct FinderSink {
    output: Output,
    mode: Mode,
    raw_paths: bool,
    delimiter: u8,
    buffer: Vec<u8>,
    count: Arc<AtomicU64>,
}

impl EntrySink for FinderSink {
    fn entry(&mut self, entry: FileEntry) -> Result<bool, SearchError> {
        if self.output.stopped() {
            return Ok(false);
        }
        match self.mode {
            Mode::Count => {
                self.count.fetch_add(1, Ordering::Relaxed);
                Ok(true)
            }
            Mode::Paths if self.raw_paths => {
                self.buffer
                    .extend_from_slice(entry.path.as_os_str().as_encoded_bytes());
                self.buffer.push(self.delimiter);
                if self.buffer.len() >= 64 * 1024 {
                    Ok(self.flush())
                } else {
                    Ok(true)
                }
            }
            Mode::Paths => Ok(self
                .output
                .data(byte_value(entry.path.as_os_str().as_encoded_bytes()))),
            Mode::Records => {
                let metadata = entry
                    .metadata
                    .ok_or_else(|| SearchError::Plan("record output requires metadata".into()))?;
                let path = byte_value(entry.path.as_os_str().as_encoded_bytes());
                let name = byte_value(
                    entry
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .as_encoded_bytes(),
                );
                let kind = match entry.kind {
                    FileKind::File => "file",
                    FileKind::Directory => "dir",
                    FileKind::Symlink => "symlink",
                    FileKind::Other => "other",
                };
                let modified: DateTime<Utc> = metadata.modified.into();
                let size = i64::try_from(metadata.size).map_err(|_| {
                    SearchError::Plan("file size exceeds shell integer range".into())
                })?;
                let mut map =
                    FxIndexMap::with_capacity_and_hasher(6, fshell_hash::FxBuildHasher::default());
                map.insert(ustr("path"), path.clone());
                map.insert(ustr("abs_path"), path);
                map.insert(ustr("name"), name);
                map.insert(ustr("type"), Val::String(kind.into()));
                map.insert(ustr("size"), Val::Int(size));
                map.insert(ustr("modified"), Val::String(modified.to_rfc3339()));
                Ok(self.output.data(Val::Map(map)))
            }
        }
    }
    fn finish(&mut self) -> Result<(), SearchError> {
        self.flush();
        Ok(())
    }
}
impl FinderSink {
    fn flush(&mut self) -> bool {
        if self.buffer.is_empty() {
            return true;
        }
        self.output.bytes(std::mem::replace(
            &mut self.buffer,
            Vec::with_capacity(64 * 1024),
        ))
    }
}

const fn option(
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

const fn count(name: &'static str) -> FlagValue {
    FlagValue::Required(Value {
        name,
        kind: ValueKind::Count,
    })
}

fn positive(value: &Val) -> Option<Val> {
    match ValueKind::Count.convert(value)? {
        Val::Int(0) => None,
        count => Some(count),
    }
}

pub static FF: CommandSpec = CommandSpec {
    name: "ff",
    aliases: &[],
    summary: "Find files by name, size, type and age",
    description: "Walks each PATH, the current directory by default, and emits a \
        record for every entry the predicates admit, with its `path`, `abs_path`, \
        `name`, `type`, `size` and `modified`. A predicate is a field, an operator \
        and a value, and `and` may join them:\n\n\
        - `name = GLOB`, `name != GLOB`: the entry's name;\n\
        - `size OP N`: N bytes, or with a unit: `kb`, `mb`, `gb`, `kib`, `mib`, `gib`;\n\
        - `modified OP AGE`: how long ago, in `s`, `min`, `h`, `d` or `w`;\n\
        - `type = KIND`: `file`, `dir`, `symlink` or `other`, at most once;\n\
        - `hidden`: as `--hidden`.\n\n\
        OP is one of `<`, `<=`, `=`, `==`, `!=`, `>=`, `>`. Other words are paths; \
        words after `--` are paths whatever they say. Hidden entries and what \
        `.ignore` and `.gitignore` exclude are left out unless asked for. Entries \
        arrive in no particular order unless `--sort` is given.",
    signature: Signature {
        flags: &[
            option(
                "hidden",
                Some('H'),
                "hidden",
                FlagValue::Switch,
                "Include hidden entries",
            ),
            option(
                "no-ignore",
                None,
                "no-ignore",
                FlagValue::Switch,
                "Include what .ignore and .gitignore exclude",
            ),
            option(
                "sort",
                None,
                "sort",
                FlagValue::Switch,
                "Emit entries in path order",
            ),
            option(
                "follow",
                Some('L'),
                "follow",
                FlagValue::Switch,
                "Follow symbolic links",
            ),
            option(
                "mode",
                None,
                "paths",
                FlagValue::Set("paths"),
                "Emit only paths",
            ),
            option(
                "mode",
                None,
                "count",
                FlagValue::Set("count"),
                "Emit only how many entries matched",
            ),
            option(
                "mode",
                Some('0'),
                "print0",
                FlagValue::Set("print0"),
                "Write paths ended by NUL bytes, for xargs -0",
            ),
            option(
                "depth",
                None,
                "depth",
                count("N"),
                "Descend at most N levels",
            ),
            option(
                "max-results",
                Some('n'),
                "max-results",
                count("N"),
                "Stop after N entries",
            ),
            option(
                "threads",
                Some('j'),
                "threads",
                FlagValue::Required(Value {
                    name: "N",
                    kind: ValueKind::Custom {
                        expected: "a positive integer",
                        convert: positive,
                    },
                }),
                "Walk with N workers",
            ),
        ],
        rest: Some(Positional {
            name: "PREDICATE|PATH",
            kind: ValueKind::Text,
            description: "",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "ff name = \"*.rs\" and size > 1mb src",
            explanation: "Rust files over a megabyte under src.",
        },
        Example {
            input: "ff type = dir and modified < 7d",
            explanation: "Directories changed in the last week.",
        },
        Example {
            input: "ff --paths name = \"*.log\" | xargs rm",
            explanation: "Delete every log file.",
        },
    ],
    related: &["files", "grep", "ls"],
    contract: Contract {
        query: true,
        ..Contract::NONE
    },
};

fn config(args: &Arguments, env: &Env) -> Result<Config, String> {
    let mode = match args.text("mode") {
        Some("paths" | "print0") => Mode::Paths,
        Some("count") => Mode::Count,
        _ => Mode::Records,
    };
    let mut plan = TraversalPlan::new(env.cwd());
    plan.hidden = args.flag("hidden");
    plan.respect_ignore = !args.flag("no-ignore");
    plan.sorted = args.flag("sort");
    plan.follow_links = args.flag("follow");
    plan.max_depth = args.int("depth").and_then(|n| usize::try_from(n).ok());
    plan.max_results = args
        .int("max-results")
        .and_then(|n| usize::try_from(n).ok());
    if let Some(threads) = args.int("threads").and_then(|n| usize::try_from(n).ok()) {
        plan.threads = threads;
    }
    plan.metadata = mode == Mode::Records;

    let words: Vec<String> = args
        .operands_before_separator()
        .iter()
        .map(Val::to_text)
        .collect();
    let mut roots = vec![];
    let mut i = 0;
    while let Some(word) = words.get(i) {
        i += 1;
        match word.as_str() {
            "and" => {}
            "hidden" => plan.hidden = true,
            "name" | "size" | "modified" | "type" => {
                let (Some(operator), Some(value)) = (words.get(i), words.get(i + 1)) else {
                    return Err(format!("{word} requires an operator and value"));
                };
                i += 2;
                let op = comparison(operator)?;
                match word.as_str() {
                    "name" => {
                        if !matches!(op, Compare::Equal | Compare::NotEqual) {
                            return Err("name supports only = and !=".into());
                        }
                        plan.names.push(
                            NamePredicate::compile(value, matches!(op, Compare::NotEqual), false)
                                .map_err(|e| e.to_string())?,
                        );
                    }
                    "size" => plan.sizes.push((op, quantity(value, true)?)),
                    "modified" => plan
                        .ages
                        .push((op, Duration::from_secs(quantity(value, false)?))),
                    _ => {
                        if !matches!(op, Compare::Equal) {
                            return Err("type supports only =".into());
                        }
                        let kind = match value.as_str() {
                            "file" => FileKind::File,
                            "dir" => FileKind::Directory,
                            "symlink" => FileKind::Symlink,
                            "other" => FileKind::Other,
                            _ => return Err(format!("unknown file type {value}")),
                        };
                        if plan.kind.replace(kind).is_some() {
                            return Err("type may only be specified once".into());
                        }
                    }
                }
            }
            path => roots.push(env.resolve_path(path)),
        }
    }
    roots.extend(
        args.operands_after_separator()
            .iter()
            .map(|path| env.resolve_path(path.to_text())),
    );
    if !roots.is_empty() {
        plan.roots = roots;
    }
    Ok(Config {
        plan,
        mode,
        null: args.text("mode") == Some("print0"),
    })
}

fn comparison(op: &str) -> Result<Compare, String> {
    match op {
        "<" => Ok(Compare::Less),
        "<=" => Ok(Compare::LessEqual),
        "=" | "==" => Ok(Compare::Equal),
        "!=" => Ok(Compare::NotEqual),
        ">=" => Ok(Compare::GreaterEqual),
        ">" => Ok(Compare::Greater),
        _ => Err(format!("unknown comparison {op}")),
    }
}

/// Exact checked decimal arithmetic: no NaN, negative values, floating-point
/// saturation, truncation of fractional units, or boundary +/-1 overflow.
fn quantity(raw: &str, size: bool) -> Result<u64, String> {
    let raw = raw.trim().to_ascii_lowercase();
    let split = raw
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(raw.len());
    let (number, unit) = raw.split_at(split);
    let multiplier: u128 = if size {
        match unit {
            "" | "b" => 1,
            "k" | "kb" => 1000,
            "m" | "mb" => 1_000_000,
            "g" | "gb" => 1_000_000_000,
            "kib" => 1024,
            "mib" => 1024 * 1024,
            "gib" => 1024 * 1024 * 1024,
            _ => return Err(format!("unknown size unit {unit}")),
        }
    } else {
        match unit {
            "" | "s" => 1,
            "m" | "min" => 60,
            "h" => 3600,
            "d" => 86400,
            "w" => 604800,
            _ => return Err(format!("unknown duration unit {unit}")),
        }
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if whole.is_empty() || fraction.contains('.') {
        return Err(format!("invalid quantity {raw}"));
    }
    let whole = whole
        .parse::<u128>()
        .map_err(|_| format!("invalid quantity {raw}"))?;
    let scale = 10u128
        .checked_pow(fraction.len().try_into().map_err(|_| "quantity overflow")?)
        .ok_or("quantity overflow")?;
    let fraction = if fraction.is_empty() {
        0
    } else {
        fraction
            .parse::<u128>()
            .map_err(|_| format!("invalid quantity {raw}"))?
    };
    let numerator = whole
        .checked_mul(scale)
        .and_then(|n| n.checked_add(fraction))
        .and_then(|n| n.checked_mul(multiplier))
        .ok_or("quantity overflow")?;
    if numerator % scale != 0 {
        return Err("quantity must resolve to whole bytes or seconds".into());
    }
    u64::try_from(numerator / scale).map_err(|_| "quantity overflow".into())
}

// Shared by replace's existing frontend; search plans themselves compile once.
#[cfg(any(feature = "replace", test))]
pub(crate) fn glob_match(pattern: &str, name: &str) -> bool {
    NamePredicate::compile(pattern, false, false).is_ok_and(|p| p.matches(&PathBuf::from(name)))
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;
    #[test]
    fn quantities_are_exact_and_checked() {
        assert_eq!(quantity("1.5mb", true).unwrap(), 1_500_000);
        assert_eq!(quantity("1mib", true).unwrap(), 1_048_576);
        assert_eq!(quantity("30min", false).unwrap(), 1800);
        for bad in ["-1", "NaN", "inf", "1.5b", "18446744073709551616"] {
            assert!(quantity(bad, true).is_err(), "{bad}");
        }
    }
    #[test]
    fn the_predicates_and_paths_come_from_the_operands() {
        let env = Env::new();
        let parse = |words: &[&str]| -> Result<Config, String> {
            let words: Vec<Val> = words.iter().map(|w| Val::String((*w).into())).collect();
            match FF.parse(&words).map_err(|e| e.to_string())? {
                fshell_engine::command::Invocation::Run(args) => config(&args, &env),
                fshell_engine::command::Invocation::Help(_) => Err("help".into()),
            }
        };
        assert!(parse(&["--typo"]).is_err());
        assert!(parse(&["size"]).is_err());
        let config = parse(&["-n", "0", "--paths", "src"]).unwrap();
        assert_eq!(config.plan.max_results, Some(0));
        assert!(!config.plan.metadata);
        assert_eq!(config.plan.roots, [env.resolve_path("src")]);
        let config = parse(&["type", "=", "dir", "--", "size"]).unwrap();
        assert_eq!(config.plan.kind, Some(FileKind::Directory));
        assert_eq!(config.plan.roots, [env.resolve_path("size")]);
    }

    #[test]
    fn filename_classes_are_supported() {
        assert!(glob_match("[ab]*.rs", "a.rs"));
    }
}
