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

use crate::error::BuiltinError;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::{FxIndexMap, ShellError};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_git::objects::CommitInfo;
use fshell_git::repo::Repository;
use fshell_git::status::Status;
use miette::SourceSpan;
use std::path::Path;
use std::sync::Arc;
use ustr::ustr;

/// How deep `git log` walks when no `-n` is given.
const DEFAULT_LOG_DEPTH: usize = 10;
/// The deepest history one invocation may walk.
const MAX_LOG_DEPTH: usize = 10_000;

/// The subcommands this builtin implements, and the only argument shapes it
/// implements them in.
pub fn accepts_git(args: &[Val]) -> bool {
    match args.first().map(Val::to_text).as_deref() {
        Some("status") | Some("branch") | Some("head") => args.len() == 1,
        Some("log") => match args.len() {
            1 => true,
            2 => args[1].to_text().parse::<usize>().is_ok(),
            3 => args[1].to_text() == "-n" && args[2].to_text().parse::<usize>().is_ok(),
            _ => false,
        },
        _ => false,
    }
}

/// Whether git itself presents this invocation's direct output: it runs the
/// invocation and means the same by it. `git head` and the bare count of
/// `git log 5` are the builtin's own, so the builtin presents those.
pub fn utility_presents(args: &[Val]) -> bool {
    match args.first().map(Val::to_text).as_deref() {
        Some("head") => false,
        Some("log") => args.len() != 2,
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

fn log_depth(args: &[Val]) -> Result<usize, ShellError> {
    let depth = match args.len() {
        1 => DEFAULT_LOG_DEPTH,
        2 => parse_depth(&args[1].to_text())?,
        _ => parse_depth(&args[2].to_text())?,
    };
    Ok(depth.min(MAX_LOG_DEPTH))
}

fn parse_depth(word: &str) -> Result<usize, ShellError> {
    word.parse::<usize>().map_err(|_| {
        ShellError::new(
            ErrorCode::InvalidArgument,
            format!("git log: '{word}' is not a number of commits"),
        )
    })
}

fn short(oid: &[u8; 20]) -> String {
    hex::encode(oid)[..7].to_string()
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

fn not_repository(path: &Path) -> ShellError {
    // 128 is the status `git` itself reports outside a repository.
    ShellError::new(
        ErrorCode::CommandFailed,
        format!("git: {} is not inside a repository", path.display()),
    )
    .with_exit_status(128)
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
    args: Vec<Val>,
    env: Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let subcommand =
        args.first()
            .map(Val::to_text)
            .ok_or_else(|| BuiltinError::MissingArgument {
                cmd: "git".into(),
                description: "a subcommand".into(),
                span: None,
            })?;
    let depth = if subcommand == "log" {
        log_depth(&args)?
    } else {
        0
    };
    let cwd = env.cwd();
    // Reaching the builtin with direct output means git cannot present this
    // invocation (`git log 5`), so the builtin prints what git would.
    let direct = env.writes_directly();
    let output = tokio::task::spawn_blocking(move || {
        let repository = Repository::discover(&cwd).map_err(|error| match error {
            fshell_git::repo::Error::NotFound => not_repository(&cwd),
            other => ShellError::new(ErrorCode::CommandFailed, format!("git: {other}"))
                .with_exit_status(128),
        })?;
        let output = match subcommand.as_str() {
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
                return Err(ShellError::new(
                    ErrorCode::InvalidArgument,
                    format!("git: '{other}' is not implemented by this builtin"),
                ));
            }
        };
        Ok::<_, ShellError>(output)
    })
    .await
    .map_err(|error| {
        ShellError::new(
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

fn status_records(repository: &Repository) -> Result<Vec<Val>, ShellError> {
    let mut pairs: Vec<(std::path::PathBuf, fshell_git::status::StatusPair)> = repository
        .status_pairs()
        .map_err(|error| ShellError::new(ErrorCode::CommandFailed, format!("git: {error}")))?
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

fn branch_records(repository: &Repository) -> Result<Vec<Val>, ShellError> {
    let mut branches = repository
        .branches()
        .map_err(|error| ShellError::new(ErrorCode::CommandFailed, format!("git: {error}")))?;
    branches.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(branches
        .into_iter()
        .map(|branch| {
            record(&[
                ("name", text(branch.name)),
                ("current", Val::Bool(branch.head)),
                ("ahead", number(u64::from(branch.ahead))),
                ("behind", number(u64::from(branch.behind))),
                ("oid", text(hex::encode(branch.oid))),
                ("short", text(short(&branch.oid))),
            ])
        })
        .collect())
}

fn head_records(repository: &Repository) -> Result<Vec<Val>, ShellError> {
    let head = repository
        .head()
        .map_err(|error| ShellError::new(ErrorCode::CommandFailed, format!("git: {error}")))?;
    Ok(vec![record(&[
        ("branch", text(head.branch.clone().unwrap_or_default())),
        ("label", text(head.label())),
        ("oid", text(head.oid.map(hex::encode).unwrap_or_default())),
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
) -> Result<Vec<([u8; 20], CommitInfo)>, ShellError> {
    let failed = |error: fshell_git::repo::Error| {
        ShellError::new(ErrorCode::CommandFailed, format!("git: {error}"))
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
        ("oid", text(hex::encode(oid))),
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
        let _ = writeln!(out, "commit {}", hex::encode(oid));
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

    #[test]
    fn the_implemented_subcommands_are_claimed_and_everything_else_is_not() {
        assert!(accepts_git(&words(&["status"])));
        assert!(accepts_git(&words(&["branch"])));
        assert!(accepts_git(&words(&["head"])));
        assert!(accepts_git(&words(&["log"])));
        assert!(accepts_git(&words(&["log", "5"])));
        assert!(accepts_git(&words(&["log", "-n", "5"])));

        assert!(!accepts_git(&[]), "no subcommand belongs to the utility");
        assert!(!accepts_git(&words(&["status", "--porcelain"])));
        assert!(!accepts_git(&words(&["commit", "-m", "x"])));
        assert!(!accepts_git(&words(&["log", "-n"])));
        assert!(!accepts_git(&words(&["log", "--all"])));
    }

    #[test]
    fn a_log_depth_is_bounded_and_must_be_a_number() {
        assert_eq!(
            log_depth(&words(&["log"])).expect("default"),
            DEFAULT_LOG_DEPTH
        );
        assert_eq!(log_depth(&words(&["log", "3"])).expect("count"), 3);
        assert_eq!(log_depth(&words(&["log", "-n", "3"])).expect("flag"), 3);
        assert!(log_depth(&words(&["log", "many"])).is_err());
        assert_eq!(
            log_depth(&words(&["log", "99999999"])).expect("bounded"),
            MAX_LOG_DEPTH
        );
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
    fn invocations_git_cannot_run_are_not_presented_by_git() {
        assert!(utility_presents(&words(&["log"])));
        assert!(utility_presents(&words(&["log", "-n", "3"])));
        assert!(utility_presents(&words(&["status"])));
        assert!(
            !utility_presents(&words(&["log", "3"])),
            "git rejects a bare count"
        );
        assert!(!utility_presents(&words(&["head"])), "git has no `head`");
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
