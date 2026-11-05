// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Builtins that share a name with a standard utility.
//!
//! These builtins give structured results for the invocations they implement,
//! and every other invocation belongs to the utility on PATH: shadowing must
//! never take an interface away (`sort -n`, `cat -v`, `ps aux`, `tail +2`,
//! `env FOO=1 cmd`). Each predicate below is the builtin's own argument
//! grammar, so the two cannot drift apart.

use fshell_core::Val;
use fshell_engine::Env;

fn is_option(arg: &Val) -> bool {
    matches!(arg, Val::String(s) if s.starts_with('-') && s != "-")
}

/// Operands only: no option at all.
fn operands_only(args: &[Val]) -> bool {
    !args.iter().any(is_option)
}

fn cat(args: &[Val]) -> bool {
    operands_only(args)
}

fn is_stdin_operand(arg: &Val) -> bool {
    matches!(arg, Val::String(s) if s == "-")
}

/// No file at all, or `-`.
fn cat_reads_stdin(args: &[Val]) -> bool {
    args.is_empty() || args.iter().any(is_stdin_operand)
}

fn sort(args: &[Val]) -> bool {
    crate::cmd::sort::parse_sort_args(args, None).is_ok()
}

/// `-n N`, `-nN` and `-N` line counts; the parser takes any other word as a
/// file name, so other options (`-c`) are checked for here.
fn head(args: &[Val]) -> bool {
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        let Val::String(word) = arg else { continue };
        if word == "-n" {
            words.next();
        } else if is_option(arg) {
            let count = word.strip_prefix("-n").unwrap_or(&word[1..]);
            if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
        }
    }
    crate::cmd::fs::parse_head_tail_args(args).is_ok()
}

/// `tail +N` (from line N) is the utility's; the builtin counts from the end.
fn tail(args: &[Val]) -> bool {
    head(args)
        && !args
            .iter()
            .any(|a| matches!(a, Val::String(s) if s.starts_with('+')))
}

/// No file, or `-`, after the line count.
fn head_tail_read_stdin(args: &[Val]) -> bool {
    crate::cmd::fs::parse_head_tail_args(args)
        .is_ok_and(|(_, files)| files.is_empty() || files.iter().any(|f| f == "-"))
}

/// The builtin sorts its input only; a file operand is the utility's.
fn sort_reads_stdin(_args: &[Val]) -> bool {
    true
}

fn uniq(args: &[Val]) -> bool {
    crate::cmd::fs::parse_uniq_args(args, None).is_ok()
}

fn uniq_reads_stdin(args: &[Val]) -> bool {
    crate::cmd::fs::parse_uniq_args(args, None).is_ok_and(|config| config.reads_stdin())
}

fn mkdir(args: &[Val]) -> bool {
    args.iter()
        .all(|a| !is_option(a) || matches!(a, Val::String(s) if s == "-p" || s == "--parents"))
}

fn diff(args: &[Val]) -> bool {
    args.len() == 2 && operands_only(args)
}

fn diff_reads_stdin(args: &[Val]) -> bool {
    args.iter().any(is_stdin_operand)
}

/// The builtin prints the environment; running a command in a modified one
/// is the utility's.
fn env(args: &[Val]) -> bool {
    args.is_empty()
}

/// One duration (`sleep 2`, `sleep 50ms`).
fn sleep(args: &[Val]) -> bool {
    args.len() == 1 && operands_only(args)
}

/// No arguments, `-a`/`-A`/`-u` (all users) and `-pPID`; BSD-style `aux`,
/// `-ef`, `-o` formats and the rest are the utility's.
fn ps(args: &[Val]) -> bool {
    args.iter().all(|a| match a {
        Val::String(s) => {
            matches!(s.as_str(), "-a" | "-A" | "-u")
                || s.strip_prefix("-p")
                    .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
        }
        _ => false,
    })
}

/// The walk's own grammar; anything else (`-H`, `--time`, `-B`) is the utility's.
fn du(args: &[Val]) -> bool {
    crate::cmd::du::parse_du_args(args, None).is_ok()
}

/// Fake filesystems (`-a`), inodes and types are implemented; `-B` is not.
fn df(args: &[Val]) -> bool {
    crate::cmd::df::parse_df_args(args, None).is_ok()
}

/// Only the subcommands the builtin implements; the rest is the utility's.
fn git(args: &[Val]) -> bool {
    crate::cmd::git::accepts_git(args)
}

/// `git status`, `branch` and `log` are read as git prints them; the records
/// are for pipelines. `git head` has no utility counterpart to defer to.
fn git_presented_by_utility(args: &[Val]) -> bool {
    crate::cmd::git::utility_presents(args)
}

use fshell_engine::Shadowing;

/// What a builtin does where it shares its name with a utility. Every
/// shadowing builtin presents its own direct output the way the utility
/// would, except where `utility_presents` hands that to the utility.
const fn shadows(
    accepts: fn(&[Val]) -> bool,
    reads_stdin: Option<fn(&[Val]) -> bool>,
) -> Shadowing {
    Shadowing {
        accepts,
        reads_stdin,
        utility_presents: None,
    }
}

const SHADOWING: &[(&str, Shadowing)] = &[
    ("cat", shadows(cat, Some(cat_reads_stdin))),
    ("df", shadows(df, None)),
    ("diff", shadows(diff, Some(diff_reads_stdin))),
    ("du", shadows(du, None)),
    ("env", shadows(env, None)),
    (
        "git",
        Shadowing {
            utility_presents: Some(git_presented_by_utility),
            ..shadows(git, None)
        },
    ),
    ("head", shadows(head, Some(head_tail_read_stdin))),
    ("mkdir", shadows(mkdir, None)),
    ("ps", shadows(ps, None)),
    ("sleep", shadows(sleep, None)),
    ("sort", shadows(sort, Some(sort_reads_stdin))),
    ("tail", shadows(tail, Some(head_tail_read_stdin))),
    ("touch", shadows(operands_only, None)),
    ("uniq", shadows(uniq, Some(uniq_reads_stdin))),
    ("which", shadows(operands_only, None)),
];

/// Builtins whose arguments are shell words — paths, flags and names — and
/// so reach them as text even when they look like numbers (`ls -1`,
/// `cat 2024`).
const WORD_ARGUMENTS: &[&str] = &[
    "cat", "cd", "df", "diff", "dirs", "du", "extract", "files", "git", "hash", "head", "ls",
    "mkdir", "pushd", "sort", "tail", "touch", "type", "uniq", "which", "z",
];

fn registered(env: &Env, name: &str) -> bool {
    env.get_builtin(name).is_some() || env.get_async_builtin(name).is_some()
}

/// Declare, for each registered shadowing builtin, which invocations it owns,
/// and which builtins take words.
///
/// Runs after every builtin — synchronous or asynchronous — is registered, and
/// replaces contracts rather than handlers, so a handler is never re-registered
/// under the wrong registry.
pub(crate) fn register(env: &Env) {
    for (name, shadowing) in SHADOWING {
        if !registered(env, name) {
            continue;
        }
        let mut contract = env.builtin_contract(name);
        contract.shadows = Some(*shadowing);
        env.set_builtin_contract(name, contract);
    }
    for name in WORD_ARGUMENTS {
        if !registered(env, name) {
            continue;
        }
        let mut contract = env.builtin_contract(name);
        contract.word_arguments = true;
        env.set_builtin_contract(name, contract);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<Val> {
        args.iter().map(|a| Val::String((*a).to_string())).collect()
    }

    #[test]
    fn builtins_keep_what_they_implement_and_hand_over_the_rest() {
        assert!(sort(&words(&["-r"])));
        assert!(!sort(&words(&["-n"])));
        assert!(!sort(&words(&["file.txt"])));
        assert!(cat(&words(&["a", "-"])));
        assert!(!cat(&words(&["-n", "a"])));
        assert!(head(&words(&["-n", "3"])));
        assert!(!head(&words(&["-c", "3"])));
        assert!(!tail(&words(&["+2", "f"])));
        assert!(ps(&words(&["-p123"])));
        assert!(!ps(&words(&["aux"])));
        assert!(env(&[]));
        assert!(!env(&words(&["FOO=1", "cmd"])));
        assert!(cat_reads_stdin(&[]));
        assert!(cat_reads_stdin(&words(&["a", "-"])));
        assert!(!cat_reads_stdin(&words(&["a"])));
        assert!(head_tail_read_stdin(&words(&["-n", "3"])));
        assert!(!head_tail_read_stdin(&words(&["-n", "3", "f"])));
        assert!(uniq_reads_stdin(&[]));
        assert!(!uniq_reads_stdin(&words(&["in.txt"])));
        assert!(diff_reads_stdin(&words(&["-", "b"])));
        assert!(du(&words(&["-sh", "src"])));
        assert!(!du(&words(&["--time", "src"])));
        assert!(df(&words(&["-h", "/"])));
        assert!(!df(&words(&["-B1M"])));
        assert!(git(&words(&["status"])));
        assert!(!git(&words(&["push", "origin", "main"])));
    }
}
