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
    ("df", shadows(df, None)),
    ("du", shadows(du, None)),
    (
        "git",
        Shadowing {
            utility_presents: Some(git_presented_by_utility),
            ..shadows(git, None)
        },
    ),
    ("ps", shadows(ps, None)),
];

/// Builtins whose arguments are shell words — paths, flags and names — and
/// so reach them as text even when they look like numbers (`ls -1`,
/// `cat 2024`).
const WORD_ARGUMENTS: &[&str] = &[
    "cd", "df", "dirs", "du", "extract", "files", "git", "hash", "ls", "pushd", "type", "z",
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
        assert!(ps(&words(&["-p123"])));
        assert!(!ps(&words(&["aux"])));
        assert!(du(&words(&["-sh", "src"])));
        assert!(!du(&words(&["--time", "src"])));
        assert!(df(&words(&["-h", "/"])));
        assert!(!df(&words(&["-B1M"])));
        assert!(git(&words(&["status"])));
        assert!(!git(&words(&["push", "origin", "main"])));
    }
}
