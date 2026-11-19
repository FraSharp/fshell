// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `git`: the repository facts a pipeline can use.
//!
//! Only `status`, `branch`, `head` and `log` are owned here, and only when
//! the shell consumes their records. Every other invocation belongs to the
//! `git` on PATH, which is what the shadowing contract in this module declares
//! — a subcommand this builtin does not implement must keep working, `git
//! status --porcelain` must still print what the utility prints, and a `git
//! log` read at the terminal is git's own.

use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, FxIndexMap};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Shadowing, Signature,
    Value, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_git::objects::CommitInfo;
use fshell_git::repo::Repository;
use fshell_git::status::Status;
use std::path::Path;
use std::sync::Arc;
use ustr::ustr;

/// How deep `git log` walks when no `-n` is given.
const DEFAULT_LOG_DEPTH: usize = 10;
/// The deepest history one invocation may walk.
const MAX_LOG_DEPTH: usize = 10_000;

const fn subcommand(
    name: &'static str,
    summary: &'static str,
    description: &'static str,
    signature: Signature,
) -> CommandSpec {
    CommandSpec {
        name,
        aliases: &[],
        summary,
        description,
        signature,
        examples: &[],
        related: &[],
        contract: Contract::NONE,
    }
}

const COUNT: Value = Value {
    name: "N",
    kind: ValueKind::Count,
};

pub static GIT: CommandSpec = CommandSpec {
    name: "git",
    aliases: &[],
    summary: "Read repository state as records",
    description: "Answers `status`, `branch`, `head` and `log` from the repository \
        directly, without starting git, as records for the shell to consume. Read \
        with nothing consuming them, `git status`, `git branch` and `git log` are \
        git's own; `git head`, which git lacks, and `git log N`, a count git does \
        not accept, print what the builtin finds. Every other subcommand and flag \
        belongs to the `git` on PATH.",
    signature: Signature {
        subcommands: &[
            subcommand(
                "status",
                "Changed paths",
                "A record per changed path: `path`, `status`, and whether it is \
                    `staged` or changed in the `worktree`.",
                Signature::NONE,
            ),
            subcommand(
                "branch",
                "Local branches",
                "A record per local branch: `name`, whether it is `current`, how \
                    far it is `ahead` and `behind` its upstream, and its `oid`.",
                Signature::NONE,
            ),
            subcommand(
                "head",
                "The checked-out commit",
                "One record: the `branch`, its `label`, the `oid`, and whether HEAD \
                    is `detached`.",
                Signature::NONE,
            ),
            subcommand(
                "log",
                "Recent commits",
                "A record per commit, newest first: `oid`, `author`, `email`, \
                    `time`, `subject`, `message` and `parents`. It walks 10 commits \
                    unless N says otherwise, and at most 10000.",
                Signature {
                    flags: &[Flag {
                        id: "max-count",
                        short: Some('n'),
                        long: Some("max-count"),
                        aliases: &[],
                        value: FlagValue::Required(COUNT),
                        description: "Walk N commits",
                    }],
                    positionals: &[Positional {
                        name: "N",
                        kind: ValueKind::Count,
                        description: "Walk N commits",
                        required: false,
                    }],
                    ..Signature::NONE
                },
            ),
        ],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "git status | filter staged | map path",
            explanation: "The staged paths.",
        },
        Example {
            input: "git log 5 | map short subject",
            explanation: "The last five commits, one line each.",
        },
    ],
    related: &[],
    contract: Contract {
        query: true,
        shadows: Some(Shadowing {
            utility_presents: Some(utility_presents),
            ..Shadowing::NONE
        }),
        word_arguments: true,
        schema: Some(crate::schema::git_schema),
        ..Contract::NONE
    },
};

/// Whether git itself presents this invocation's direct output: it runs the
/// invocation and means the same by it. `git head` and the bare count of
/// `git log 5` are the builtin's own, so the builtin presents those.
fn utility_presents(args: &Arguments) -> bool {
    match args.subcommand() {
        Some(sub) if sub.spec().name == "head" => false,
        Some(sub) if sub.spec().name == "log" => sub.operand("N").is_none(),
        _ => true,
    }
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Clean => "clean",
        Status::Modified => "modified",
        Status::Added => "added",
        Status::Renamed => "renamed",
        Status::Deleted => "deleted",
        Status::TypeChange => "typechange",
        Status::Ignored => "ignored",
        Status::Conflicted => "conflicted",
        Status::Untracked => "untracked",
    }
}

fn log_depth(log: &Arguments) -> usize {
    log.int("max-count")
        .or_else(|| match log.operand("N") {
            Some(Val::Int(n)) => Some(*n),
            _ => None,
        })
        .map_or(DEFAULT_LOG_DEPTH, |n| {
            usize::try_from(n).unwrap_or(usize::MAX)
        })
        .min(MAX_LOG_DEPTH)
}

fn short(oid: &[u8; 20]) -> String {
    fshell_hash::hex::encode(oid.as_slice())[..7].to_string()
}

fn record(fields: &[(&str, Val)]) -> Val {
    let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
    for (name, value) in fields {
        map.insert(ustr(name), value.clone());
    }
    Val::Map(map)
}

fn text(value: String) -> Val {
    Val::String(value)
}

fn number(value: u64) -> Val {
    Val::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

fn not_repository(path: &Path) -> Diagnostic {
    // 128 is the status `git` itself reports outside a repository.
    Diagnostic::command(
        ErrorCode::CommandFailed,
        format!("git: {} is not inside a repository", path.display()),
    )
    .with_status(fshell_core::diagnostic::ExitStatus::new(128))
}

/// What one invocation answers with: records for the shell to consume, or
/// the text git itself would print.
enum Output {
    Records(Vec<Val>),
    Text(String),
}

/// `git status | git branch | git head | git log [-n N | N]`
pub async fn git_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let Some(sub) = args.subcommand() else {
        return Err(Diagnostic::for_code(
            ErrorCode::MissingArgument,
            "git: missing subcommand",
        ));
    };
    let subcommand = sub.spec().name;
    let depth = log_depth(sub);
    let cwd = env.cwd();
    // Reaching the builtin with direct output means git cannot present this
    // invocation (`git log 5`), so the builtin prints what git would.
    let direct = env.writes_directly();
    let output = tokio::task::spawn_blocking(move || {
        let repository = Repository::discover(&cwd).map_err(|error| match error {
            fshell_git::repo::Error::NotFound => not_repository(&cwd),
            other => Diagnostic::command(ErrorCode::CommandFailed, format!("git: {other}"))
                .with_status(fshell_core::diagnostic::ExitStatus::new(128)),
        })?;
        let output = match subcommand {
            "status" => Output::Records(status_records(&repository)?),
            "branch" => Output::Records(branch_records(&repository)?),
            "head" => Output::Records(head_records(&repository)?),
            "log" if direct => Output::Text(log_text(&log_commits(&repository, depth)?)),
            "log" => Output::Records(
                log_commits(&repository, depth)?
                    .iter()
                    .map(|(oid, commit)| log_record(oid, commit))
                    .collect(),
            ),
            other => {
                return Err(Diagnostic::for_code(
                    ErrorCode::InvalidArgument,
                    format!("git: '{other}' is not implemented by this builtin"),
                ));
            }
        };
        Ok::<_, Diagnostic>(output)
    })
    .await
    .map_err(|error| {
        Diagnostic::for_code(
            ErrorCode::General,
            format!("git: the repository task stopped: {error}"),
        )
    })??;

    let records = match output {
        Output::Records(records) => records,
        Output::Text(text) => return crate::utils::write_stdout(&text),
    };
    for value in records {
        if tx
            .send(PipelinePayload::Data(Arc::new(value)))
            .await
            .is_err()
        {
            break;
        }
    }
    Ok(())
}

fn status_records(repository: &Repository) -> Result<Vec<Val>, Diagnostic> {
    let mut pairs: Vec<(std::path::PathBuf, fshell_git::status::StatusPair)> = repository
        .status_pairs()
        .map_err(|error| Diagnostic::for_code(ErrorCode::CommandFailed, format!("git: {error}")))?
        .into_iter()
        // `git status` reports changes only; an ignored path is not one.
        .filter(|(_, pair)| {
            (pair.staged.is_some() || pair.worktree.is_some()) && pair.combined() != Status::Ignored
        })
        .collect();
    pairs.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(pairs
        .into_iter()
        .map(|(path, pair)| {
            record(&[
                ("path", text(path.display().to_string())),
                ("status", text(status_name(pair.combined()).to_string())),
                (
                    "staged",
                    text(pair.staged.map(status_name).unwrap_or("").to_string()),
                ),
                (
                    "worktree",
                    text(pair.worktree.map(status_name).unwrap_or("").to_string()),
                ),
            ])
        })
        .collect())
}

fn branch_records(repository: &Repository) -> Result<Vec<Val>, Diagnostic> {
    let mut branches = repository
        .branches()
        .map_err(|error| Diagnostic::for_code(ErrorCode::CommandFailed, format!("git: {error}")))?;
    branches.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(branches
        .into_iter()
        .map(|branch| {
            record(&[
                ("name", text(branch.name)),
                ("current", Val::Bool(branch.head)),
                ("ahead", number(u64::from(branch.ahead))),
                ("behind", number(u64::from(branch.behind))),
                ("oid", text(fshell_hash::hex::encode(&branch.oid))),
                ("short", text(short(&branch.oid))),
            ])
        })
        .collect())
}

fn head_records(repository: &Repository) -> Result<Vec<Val>, Diagnostic> {
    let head = repository
        .head()
        .map_err(|error| Diagnostic::for_code(ErrorCode::CommandFailed, format!("git: {error}")))?;
    Ok(vec![record(&[
        ("branch", text(head.branch.clone().unwrap_or_default())),
        ("label", text(head.label())),
        (
            "oid",
            text(
                head.oid
                    .map(|oid| fshell_hash::hex::encode(&oid))
                    .unwrap_or_default(),
            ),
        ),
        (
            "short",
            text(head.oid.map(|oid| short(&oid)).unwrap_or_default()),
        ),
        ("detached", Val::Bool(head.detached)),
    ])])
}

/// The first `depth` commits of HEAD's first-parent history, newest first.
fn log_commits(
    repository: &Repository,
    depth: usize,
) -> Result<Vec<([u8; 20], CommitInfo)>, Diagnostic> {
    let failed = |error: fshell_git::repo::Error| {
        Diagnostic::for_code(ErrorCode::CommandFailed, format!("git: {error}"))
    };
    let mut oid = repository.head().map_err(failed)?.oid;
    let mut commits = Vec::new();
    while let (Some(current), true) = (oid, commits.len() < depth) {
        let commit = repository.read_commit(&current).map_err(failed)?;
        oid = commit.parents.first().copied();
        commits.push((current, commit));
    }
    Ok(commits)
}

fn log_record(oid: &[u8; 20], commit: &CommitInfo) -> Val {
    let (subject, body) = match commit.message.split_once('\n') {
        Some((subject, body)) => (subject.to_string(), body.trim().to_string()),
        None => (commit.message.clone(), String::new()),
    };
    record(&[
        ("oid", text(fshell_hash::hex::encode(oid.as_slice()))),
        ("short", text(short(oid))),
        ("author", text(commit.author.name.clone())),
        ("email", text(commit.author.email.clone())),
        (
            "time",
            chrono::DateTime::from_timestamp(commit.author.seconds, 0)
                .map(Val::DateTime)
                .unwrap_or(Val::Null),
        ),
        ("subject", text(subject)),
        ("message", text(body)),
        ("parents", number(commit.parents.len() as u64)),
    ])
}

/// The commits as `git log` prints them by default (`--pretty=medium`): the
/// author date in the author's own offset, and every message line indented.
fn log_text(commits: &[([u8; 20], CommitInfo)]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for (index, (oid, commit)) in commits.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let _ = writeln!(out, "commit {}", fshell_hash::hex::encode(oid.as_slice()));
        if commit.parents.len() > 1 {
            let parents: Vec<String> = commit.parents.iter().map(short).collect();
            let _ = writeln!(out, "Merge: {}", parents.join(" "));
        }
        let author = &commit.author;
        let _ = writeln!(out, "Author: {} <{}>", author.name, author.email);
        let _ = writeln!(out, "Date:   {}\n", git_date(author.seconds, author.offset));
        for line in commit.message.lines() {
            let _ = writeln!(out, "    {line}");
        }
    }
    out
}

/// git's default date: `Tue Nov 3 21:06:53 2026 +0100`, in `offset`.
fn git_date(seconds: i64, offset: i32) -> String {
    let moment = chrono::DateTime::from_timestamp(seconds, 0).unwrap_or_default();
    match chrono::FixedOffset::east_opt(offset) {
        Some(zone) => moment.with_timezone(&zone),
        None => moment.fixed_offset(),
    }
    .format("%a %b %-d %H:%M:%S %Y %z")
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<Val> {
        args.iter().map(|a| Val::String((*a).to_string())).collect()
    }

    fn parse(args: &[&str]) -> Option<Arguments> {
        match GIT.parse(&words(args)) {
            Ok(fshell_engine::command::Invocation::Run(arguments)) => Some(arguments),
            _ => None,
        }
    }

    #[test]
    fn the_implemented_subcommands_are_claimed_and_everything_else_is_not() {
        for args in [
            &["status"][..],
            &["branch"],
            &["head"],
            &["log"],
            &["log", "5"],
            &["log", "-n", "5"],
            &["log", "-n5"],
            &["log", "--max-count=5"],
        ] {
            assert!(parse(args).is_some(), "{args:?}");
        }
        for args in [
            &[][..],
            &["status", "--porcelain"],
            &["commit", "-m", "x"],
            &["log", "-n"],
            &["log", "--all"],
            &["log", "many"],
            &["-C", "repo", "status"],
        ] {
            assert!(parse(args).is_none(), "{args:?}");
        }
    }

    #[test]
    fn a_log_depth_is_bounded_and_defaults_to_ten() -> Result<(), &'static str> {
        let depth = |args: &[&str]| -> Result<usize, &'static str> {
            let git = parse(args).ok_or("not admitted")?;
            Ok(log_depth(git.subcommand().ok_or("no subcommand")?))
        };
        assert_eq!(depth(&["log"])?, DEFAULT_LOG_DEPTH);
        assert_eq!(depth(&["log", "3"])?, 3);
        assert_eq!(depth(&["log", "-n", "3"])?, 3);
        assert_eq!(depth(&["log", "99999999"])?, MAX_LOG_DEPTH);
        Ok(())
    }

    #[test]
    fn a_date_reads_as_git_prints_it_in_the_signers_offset() {
        assert_eq!(
            git_date(1_700_000_000, 90 * 60),
            "Tue Nov 14 23:43:20 2023 +0130"
        );
        assert_eq!(
            git_date(1_700_000_000, -5 * 3600),
            "Tue Nov 14 17:13:20 2023 -0500"
        );
    }

    #[test]
    fn invocations_git_cannot_run_are_not_presented_by_git() -> Result<(), &'static str> {
        let presents = |args: &[&str]| parse(args).map(|git| utility_presents(&git));
        assert_eq!(presents(&["log"]), Some(true));
        assert_eq!(presents(&["log", "-n", "3"]), Some(true));
        assert_eq!(presents(&["status"]), Some(true));
        assert_eq!(
            presents(&["log", "3"]),
            Some(false),
            "git rejects a bare count"
        );
        assert_eq!(presents(&["head"]), Some(false), "git has no `head`");
        Ok(())
    }

    #[test]
    fn every_status_has_a_name() {
        for status in [
            Status::Clean,
            Status::Modified,
            Status::Added,
            Status::Renamed,
            Status::Deleted,
            Status::TypeChange,
            Status::Ignored,
            Status::Conflicted,
            Status::Untracked,
        ] {
            assert!(!status_name(status).is_empty());
        }
    }
}
