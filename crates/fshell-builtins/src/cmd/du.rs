// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `du`: the bytes each path occupies, as records or as terminal output.
//!
//! The walk itself lives in `fshell_disk`; this module owns the argument
//! grammar, capability checks and the two output shapes.

use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::{FxIndexMap, ShellError};
use fshell_disk::human::human_size;
use fshell_disk::usage::{Node, NodeKind, Options, Usage, Walker};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use miette::SourceSpan;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use ustr::ustr;

/// The unit a terminal listing prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Units {
    /// Whole kibibytes, the `du` default.
    Kibi,
    /// `4.0K`, `23M`.
    Human,
    /// Exact bytes, implied by `--bytes`.
    Bytes,
}

/// A parsed `du` invocation.
#[derive(Clone, Debug)]
pub struct DuArgs {
    pub options: Options,
    pub paths: Vec<String>,
    pub units: Units,
    pub total: bool,
    pub help: bool,
}

impl DuArgs {
    fn new() -> Self {
        Self {
            options: Options::default(),
            paths: Vec::new(),
            units: Units::Kibi,
            total: false,
            help: false,
        }
    }
}

/// Parse `du` arguments. Any flag this builtin does not implement is an error,
/// which is how [`crate::shadowing`] hands that invocation to the utility.
pub fn parse_du_args(args: &[Val], span: Option<SourceSpan>) -> Result<DuArgs, ShellError> {
    let mut parsed = DuArgs::new();
    let mut excludes: Vec<String> = Vec::new();
    let mut words = args.iter().map(Val::to_text);
    let mut operands_only = false;

    while let Some(word) = words.next() {
        if operands_only || word == "-" || !word.starts_with('-') {
            parsed.paths.push(word);
            continue;
        }
        if word == "--" {
            operands_only = true;
            continue;
        }
        if let Some(long) = word.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (long, None),
            };
            match name {
                "all" => parsed.options.all = true,
                "apparent-size" => parsed.options.apparent = true,
                "bytes" => {
                    parsed.options.apparent = true;
                    parsed.units = Units::Bytes;
                }
                "dereference" => parsed.options.follow_links = true,
                "one-file-system" => parsed.options.one_file_system = true,
                "summarize" => parsed.options.max_depth = Some(0),
                "human-readable" => parsed.units = Units::Human,
                "total" => parsed.total = true,
                "help" => parsed.help = true,
                "max-depth" => {
                    let value = match inline {
                        Some(value) => value,
                        None => words.next().unwrap_or_default(),
                    };
                    parsed.options.max_depth = Some(depth(&value, span)?);
                }
                "exclude" => {
                    let value = match inline {
                        Some(value) => value,
                        None => words.next().unwrap_or_default(),
                    };
                    excludes.push(value);
                }
                _ => return Err(unsupported(&word, span)),
            }
            continue;
        }
        let mut shorts = word.trim_start_matches('-').chars();
        while let Some(flag) = shorts.next() {
            match flag {
                'a' => parsed.options.all = true,
                'b' => {
                    parsed.options.apparent = true;
                    parsed.units = Units::Bytes;
                }
                'k' => parsed.units = Units::Kibi,
                'L' => parsed.options.follow_links = true,
                'x' => parsed.options.one_file_system = true,
                's' => parsed.options.max_depth = Some(0),
                'h' => parsed.units = Units::Human,
                'c' => parsed.total = true,
                'd' => {
                    let rest: String = shorts.collect();
                    let value = if rest.is_empty() {
                        words.next().unwrap_or_default()
                    } else {
                        rest
                    };
                    parsed.options.max_depth = Some(depth(&value, span)?);
                    break;
                }
                _ => return Err(unsupported(&word, span)),
            }
        }
    }

    if !excludes.is_empty() {
        parsed.options = parsed.options.exclude(&excludes).map_err(|error| {
            at(
                ShellError::new(ErrorCode::InvalidArgument, format!("du: {error}")),
                span,
            )
        })?;
    }
    Ok(parsed)
}

fn unsupported(word: &str, span: Option<SourceSpan>) -> ShellError {
    at(
        ShellError::new(
            ErrorCode::InvalidArgument,
            format!("du: unsupported option '{word}'"),
        )
        .with_help("Run `help du` for the options this builtin implements."),
        span,
    )
}

/// Attach the source span when the call site has one.
fn at(error: ShellError, span: Option<SourceSpan>) -> ShellError {
    match span {
        Some(span) => error.with_span(span),
        None => error,
    }
}

fn depth(value: &str, span: Option<SourceSpan>) -> Result<usize, ShellError> {
    value.parse::<usize>().map_err(|_| {
        at(
            ShellError::new(
                ErrorCode::InvalidArgument,
                format!("du: invalid depth '{value}'"),
            ),
            span,
        )
    })
}

/// One root as the user spelled it, alongside the path the walker reads.
struct Root {
    resolved: PathBuf,
    display: String,
}

fn roots(paths: &[String], env: &Env) -> Vec<Root> {
    if paths.is_empty() {
        return vec![Root {
            resolved: env.cwd(),
            display: ".".to_string(),
        }];
    }
    paths
        .iter()
        .map(|path| Root {
            resolved: crate::utils::resolve_user_path(path, env),
            display: path.clone(),
        })
        .collect()
}

/// Report a walked path under the spelling the user typed, the way `du`
/// prints `src/file` for `du src`.
fn display_path(node: &Path, root: &Root) -> String {
    match node.strip_prefix(&root.resolved) {
        Ok(rest) if rest.as_os_str().is_empty() => root.display.clone(),
        Ok(rest) => Path::new(&root.display).join(rest).display().to_string(),
        Err(_) => node.display().to_string(),
    }
}

/// One reported path as a pipeline record.
fn node_record(node: &Node, path: String, human: bool) -> Val {
    let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
    map.insert(ustr("path"), Val::String(path));
    map.insert(
        ustr("type"),
        Val::String(
            match node.kind {
                NodeKind::Directory => "dir",
                NodeKind::File => "file",
            }
            .to_string(),
        ),
    );
    map.insert(ustr("size"), Val::Int(bytes(node.total)));
    map.insert(ustr("own"), Val::Int(bytes(node.own)));
    map.insert(ustr("files"), Val::Int(node.files as i64));
    map.insert(ustr("dirs"), Val::Int(node.dirs as i64));
    if human {
        map.insert(ustr("size_human"), Val::String(human_size(node.total)));
    }
    Val::Map(map)
}

fn bytes(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn size_text(bytes: u64, units: Units) -> String {
    match units {
        Units::Human => human_size(bytes),
        Units::Bytes => bytes.to_string(),
        Units::Kibi => fshell_disk::human::blocks_kib(bytes).to_string(),
    }
}

fn render_text(roots: &[Root], usages: &[Usage], units: Units, total: bool) -> String {
    let mut out = String::new();
    let mut sum = 0u64;
    for (root, usage) in roots.iter().zip(usages) {
        sum += usage.total;
        for node in &usage.nodes {
            let _ = writeln!(
                out,
                "{}\t{}",
                size_text(node.total, units),
                display_path(&node.path, root)
            );
        }
    }
    if total {
        let _ = writeln!(out, "{}\ttotal", size_text(sum, units));
    }
    out
}

/// `du [OPTION]... [PATH]...`
pub async fn du_builtin(
    _in_rx: Option<PipeStream>,
    args: Vec<Val>,
    env: Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let parsed = parse_du_args(&args, span)?;
    if parsed.help {
        let topic = crate::help::find_topic("du")
            .ok_or_else(|| ShellError::new(ErrorCode::General, "du: help is unavailable"))?;
        let color = env.options.read().error_color;
        return crate::utils::emit_text(&env, &tx, crate::help::render_full(topic, color)).await;
    }
    let roots = roots(&parsed.paths, &env);
    for root in &roots {
        env.enforce_capability("du", CapAction::ReadDir(root.resolved.clone()))?;
        env.track_read(root.resolved.clone());
    }

    let options = parsed.options.clone();
    let permit = env.clone();
    let walked = roots
        .iter()
        .map(|root| root.resolved.clone())
        .collect::<Vec<_>>();
    let measured = tokio::task::spawn_blocking(move || {
        let walker = Walker::new(options)
            .with_read_filter(Arc::new(move |path: &Path| permit.may_read_dir(path)));
        walked
            .iter()
            .map(|root| walker.usage(root))
            .collect::<Vec<Usage>>()
    })
    .await
    .map_err(|error| {
        ShellError::new(
            ErrorCode::General,
            format!("du: the measurement task stopped: {error}"),
        )
    })?;

    let mut failures: Vec<String> = Vec::new();
    for usage in &measured {
        for warning in &usage.warnings {
            failures.push(format!("{}: {}", warning.path.display(), warning.message));
        }
    }

    if crate::utils::writes_directly(&env) {
        crate::utils::write_stdout(&render_text(&roots, &measured, parsed.units, parsed.total))?;
    } else {
        for (root, usage) in roots.iter().zip(&measured) {
            for node in &usage.nodes {
                let record = node_record(
                    node,
                    display_path(&node.path, root),
                    parsed.units == Units::Human,
                );
                if tx
                    .send(PipelinePayload::Data(Arc::new(record)))
                    .await
                    .is_err()
                {
                    return Ok(());
                }
            }
        }
        if parsed.total {
            let sum: u64 = measured.iter().map(|usage| usage.total).sum();
            let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            map.insert(ustr("path"), Val::String("total".to_string()));
            map.insert(ustr("type"), Val::String("total".to_string()));
            map.insert(ustr("size"), Val::Int(bytes(sum)));
            map.insert(ustr("own"), Val::Int(0));
            map.insert(ustr("files"), Val::Int(0));
            map.insert(ustr("dirs"), Val::Int(0));
            if parsed.units == Units::Human {
                map.insert(ustr("size_human"), Val::String(human_size(sum)));
            }
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::Map(map))))
                .await;
        }
    }

    if failures.is_empty() {
        return Ok(());
    }
    Err(ShellError::new(
        ErrorCode::CommandFailed,
        format!("du: {}\n{}", failures.join("\n"), summary(&failures)),
    )
    .with_exit_status(1))
}

fn summary(failures: &[String]) -> String {
    format!("{} path(s) could not be measured", failures.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<Val> {
        args.iter().map(|a| Val::String((*a).to_string())).collect()
    }

    #[test]
    fn flags_and_paths_parse_together() {
        let parsed = parse_du_args(&words(&["-ah", "src", "build"]), None).expect("du -ah");
        assert!(parsed.options.all);
        assert_eq!(parsed.units, Units::Human);
        assert_eq!(parsed.paths, vec!["src".to_string(), "build".to_string()]);
    }

    #[test]
    fn terminal_units_default_to_kibibytes_and_b_is_exact() {
        assert_eq!(
            parse_du_args(&words(&["."]), None).expect("du").units,
            Units::Kibi
        );
        let exact = parse_du_args(&words(&["-b", "."]), None).expect("du -b");
        assert_eq!(exact.units, Units::Bytes);
        assert!(exact.options.apparent);
        assert_eq!(size_text(4096, Units::Kibi), "4");
        assert_eq!(size_text(4096, Units::Human), "4.0K");
        assert_eq!(size_text(4096, Units::Bytes), "4096");
    }

    #[test]
    fn reported_paths_keep_the_spelling_the_user_typed() {
        let root = Root {
            resolved: PathBuf::from("/work/src"),
            display: "src".to_string(),
        };
        assert_eq!(display_path(Path::new("/work/src"), &root), "src");
        assert_eq!(
            display_path(Path::new("/work/src/nested/file.rs"), &root),
            "src/nested/file.rs"
        );
    }

    #[test]
    fn the_depth_flag_takes_a_separate_attached_or_long_value() {
        assert_eq!(
            parse_du_args(&words(&["-d", "2"]), None)
                .expect("separate")
                .options
                .max_depth,
            Some(2)
        );
        assert_eq!(
            parse_du_args(&words(&["-d3"]), None)
                .expect("attached")
                .options
                .max_depth,
            Some(3)
        );
        assert_eq!(
            parse_du_args(&words(&["--max-depth=4"]), None)
                .expect("long")
                .options
                .max_depth,
            Some(4)
        );
    }

    #[test]
    fn exclusion_patterns_compile_and_match_below_the_root() {
        let parsed =
            parse_du_args(&words(&["--exclude", "node_modules", "."]), None).expect("exclude");
        assert!(parsed.options.excludes(Path::new("/a/b/node_modules")));
        assert!(!parsed.options.excludes(Path::new("/a/b/src")));
    }

    #[test]
    fn summarize_reports_only_the_root() {
        let parsed = parse_du_args(&words(&["-s"]), None).expect("summarize");
        assert_eq!(parsed.options.max_depth, Some(0));
    }

    #[test]
    fn an_unimplemented_option_is_rejected_so_the_utility_gets_it() {
        assert!(parse_du_args(&words(&["-H", "."]), None).is_err());
        assert!(parse_du_args(&words(&["--time", "."]), None).is_err());
        assert!(parse_du_args(&words(&["-d", "many"]), None).is_err());
    }

    #[test]
    fn a_double_dash_ends_option_parsing() {
        let parsed = parse_du_args(&words(&["--", "-h"]), None).expect("operand");
        assert_eq!(parsed.paths, vec!["-h".to_string()]);
        assert_eq!(parsed.units, Units::Kibi);
    }

    #[test]
    fn text_rendering_puts_the_size_before_the_path() {
        let root = Root {
            resolved: PathBuf::from("."),
            display: ".".to_string(),
        };
        let usage = fshell_disk::usage(&root.resolved);
        let text = render_text(&[root], &[usage], Units::Human, false);
        assert!(text.lines().all(|line| line.contains('\t')));
    }
}
