// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `du`: the bytes each path occupies, as records or as terminal output.
//!
//! The walk itself lives in `fshell_disk`; this module owns the argument
//! specification, capability checks and the two output shapes.

use crate::utils::saturating_i64;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, FxIndexMap};
use fshell_disk::human::human_size;
use fshell_disk::usage::{Node, NodeKind, Options, Usage, Walker};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Shadowing, Signature,
    Value, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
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
}

impl DuArgs {
    fn from_arguments(args: &Arguments, span: Option<Span>) -> Result<Self, Diagnostic> {
        let units = match args.text("units") {
            Some("bytes") => Units::Bytes,
            Some("human") => Units::Human,
            _ => Units::Kibi,
        };
        let mut options = Options {
            all: args.flag("all"),
            apparent: args.flag("apparent-size")
                || args.values("units").iter().any(|u| u.to_text() == "bytes"),
            follow_links: args.flag("dereference"),
            one_file_system: args.flag("one-file-system"),
            max_depth: if args.flag("summarize") {
                Some(0)
            } else {
                args.int("max-depth")
                    .map(|depth| usize::try_from(depth).unwrap_or(usize::MAX))
            },
            ..Options::default()
        };
        let excludes: Vec<String> = args.values("exclude").iter().map(Val::to_text).collect();
        if !excludes.is_empty() {
            options = options.exclude(&excludes).map_err(|error| {
                at(
                    Diagnostic::for_code(ErrorCode::InvalidArgument, format!("du: {error}")),
                    span,
                )
            })?;
        }
        Ok(DuArgs {
            options,
            paths: args.rest().iter().map(Val::to_text).collect(),
            units,
            total: args.flag("total"),
        })
    }
}

const fn units(
    short: char,
    long: Option<&'static str>,
    unit: &'static str,
    description: &'static str,
) -> Flag {
    Flag {
        id: "units",
        short: Some(short),
        long,
        aliases: &[],
        value: FlagValue::Set(unit),
        description,
    }
}

pub static DU: CommandSpec = CommandSpec {
    name: "du",
    aliases: &[],
    summary: "Measure the disk space paths use",
    description: "Walks each PATH, the current directory by default, and reports \
        the space each directory and the files under it occupy. At a terminal it \
        shows those records as a table; read directly (redirected, or in a shell \
        that does not present records) it prints the utility's `SIZE<TAB>PATH` \
        lines; in a pipeline it emits a record per path with `size` and `own` in \
        bytes. A path that cannot be read is reported and the command fails once \
        the rest are measured.",
    notes: include_str!("../notes/du.md"),
    signature: Signature {
        flags: &[
            Flag::switch(
                "all",
                Some('a'),
                Some("all"),
                "Report files as well as directories",
            ),
            Flag::switch(
                "apparent-size",
                None,
                Some("apparent-size"),
                "Measure file lengths rather than the blocks they occupy",
            ),
            units(
                'b',
                Some("bytes"),
                "bytes",
                "Print exact apparent sizes in bytes",
            ),
            units('k', None, "kibi", "Print sizes in kibibytes (the default)"),
            units(
                'h',
                Some("human-readable"),
                "human",
                "Print sizes such as 4.0K and 23M",
            ),
            Flag::switch(
                "dereference",
                Some('L'),
                Some("dereference"),
                "Follow every symbolic link",
            ),
            Flag::switch(
                "one-file-system",
                Some('x'),
                Some("one-file-system"),
                "Stay on the file system each PATH is on",
            ),
            Flag::switch(
                "summarize",
                Some('s'),
                Some("summarize"),
                "Report only each PATH itself",
            ),
            Flag {
                id: "max-depth",
                short: Some('d'),
                long: Some("max-depth"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "DEPTH",
                    kind: ValueKind::Count,
                }),
                description: "Report directories at most DEPTH levels below PATH",
            },
            Flag::switch(
                "total",
                Some('c'),
                Some("total"),
                "Add a total of every PATH",
            ),
            Flag {
                id: "exclude",
                short: None,
                long: Some("exclude"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "PATTERN",
                    kind: ValueKind::Text,
                }),
                description: "Skip paths matching the glob PATTERN; repeatable",
            },
        ],
        rest: Some(Positional {
            name: "PATH",
            kind: ValueKind::Path,
            description: "",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "du -sh src",
            explanation: "The total size of src, human-readable.",
        },
        Example {
            input: "du -d 1 | sort size desc | head -n 5",
            explanation: "The five largest directories just below this one.",
        },
    ],
    related: &["df", "ls"],
    contract: Contract {
        query: true,
        shadows: Some(Shadowing::NONE),
        word_arguments: true,
        schema: Some(crate::schema::du_schema),
        ..Contract::NONE
    },
};

/// Attach the source span when the call site has one.
fn at(error: Diagnostic, span: Option<Span>) -> Diagnostic {
    error.maybe_with_span(span)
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
    let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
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
    map.insert(ustr("size"), Val::Int(saturating_i64(node.total)));
    map.insert(ustr("own"), Val::Int(saturating_i64(node.own)));
    map.insert(ustr("files"), Val::Int(saturating_i64(node.files)));
    map.insert(ustr("dirs"), Val::Int(saturating_i64(node.dirs)));
    if human {
        map.insert(ustr("size_human"), Val::String(human_size(node.total)));
    }
    Val::Map(map)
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
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let parsed = DuArgs::from_arguments(&args, span)?;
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
        Diagnostic::for_code(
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

    if env.writes_directly() && !env.presents_records() {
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
            let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            map.insert(ustr("path"), Val::String("total".to_string()));
            map.insert(ustr("type"), Val::String("total".to_string()));
            map.insert(ustr("size"), Val::Int(saturating_i64(sum)));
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
    Err(Diagnostic::command(
        ErrorCode::CommandFailed,
        format!("du: {}\n{}", failures.join("\n"), summary(&failures)),
    )
    .with_status(fshell_core::diagnostic::ExitStatus::new(1)))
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

    /// `args` as the registered `du` receives them, or why they are not.
    fn parse_du_args(args: &[Val], span: Option<Span>) -> Result<DuArgs, Diagnostic> {
        match DU.parse(args)? {
            fshell_engine::command::Invocation::Run(arguments) => {
                DuArgs::from_arguments(&arguments, span)
            }
            fshell_engine::command::Invocation::Help(_) => Err("help".into()),
        }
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
