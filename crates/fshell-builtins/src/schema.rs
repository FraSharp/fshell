// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The record fields each query builtin emits.
//!
//! A contract's schema is what a downstream stage offers when it completes a
//! field name — `ls | filter <TAB>` lists the fields `ls` produces — so the
//! field list lives next to the builtin that emits it rather than in the
//! completer, which only knows names.

use fshell_core::Val;
use fshell_engine::{BuiltinContract, Env};

/// A schema resolver: the fields for the arguments a builtin was given.
pub type Schema = fn(&[Val]) -> &'static [&'static str];

const LS: &[&str] = &[
    "name",
    "type",
    "size",
    "last_modified",
    "permissions",
    "git_status",
    "is_executable",
    "is_symlink",
];
const PS: &[&str] = &[
    "pid", "ppid", "user", "cpu", "rss", "vsize", "state", "command", "args", "comm", "nice",
];
const DU: &[&str] = &["path", "type", "size", "own", "files", "dirs", "size_human"];
const DF: &[&str] = &[
    "filesystem",
    "mount",
    "type",
    "size",
    "used",
    "available",
    "use_percent",
    "inodes",
    "inodes_used",
    "inodes_free",
    "inode_percent",
    "read_only",
];
const DOCTOR: &[&str] = &["check", "status", "detail", "hint"];
const FILES: &[&str] = &["name", "path", "type", "size", "last_modified"];
const GIT_STATUS: &[&str] = &["path", "status", "staged", "worktree"];
const GIT_BRANCH: &[&str] = &["name", "current", "ahead", "behind", "oid", "short"];
const GIT_HEAD: &[&str] = &["branch", "label", "oid", "short", "detached"];
const GIT_LOG: &[&str] = &[
    "oid", "short", "author", "email", "time", "subject", "message", "parents",
];

fn ls_schema(_args: &[Val]) -> &'static [&'static str] {
    LS
}

fn ps_schema(_args: &[Val]) -> &'static [&'static str] {
    PS
}

fn du_schema(_args: &[Val]) -> &'static [&'static str] {
    DU
}

fn df_schema(_args: &[Val]) -> &'static [&'static str] {
    DF
}

fn doctor_schema(_args: &[Val]) -> &'static [&'static str] {
    DOCTOR
}

fn files_schema(_args: &[Val]) -> &'static [&'static str] {
    FILES
}

/// `git`'s fields depend on the subcommand it was asked for.
fn git_schema(args: &[Val]) -> &'static [&'static str] {
    match args.first().map(Val::to_text).as_deref() {
        Some("branch") => GIT_BRANCH,
        Some("head") => GIT_HEAD,
        Some("log") => GIT_LOG,
        Some("status") => GIT_STATUS,
        // No subcommand is the utility's; the union is the best a reader of
        // the contract can be offered.
        _ => GIT_STATUS,
    }
}

const SCHEMAS: &[(&str, Schema)] = &[
    ("ls", ls_schema),
    ("ps", ps_schema),
    ("du", du_schema),
    ("df", df_schema),
    ("doctor", doctor_schema),
    ("files", files_schema),
    ("git", git_schema),
];

/// Declare each registered query builtin's fields.
///
/// A builtin that declares a schema answers with records, so it is marked as a
/// query in the same pass: the two facts come from one table and cannot drift.
pub(crate) fn register(env: &Env) {
    for (name, schema) in SCHEMAS {
        if env.get_builtin(name).is_none() && env.get_async_builtin(name).is_none() {
            continue;
        }
        let mut contract: BuiltinContract = env.builtin_contract(name);
        contract.query = true;
        contract.schema = Some(*schema);
        env.set_builtin_contract(name, contract);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_engine::Env;

    fn words(args: &[&str]) -> Vec<Val> {
        args.iter().map(|a| Val::String((*a).to_string())).collect()
    }

    fn registered() -> Env {
        let env = Env::for_command();
        crate::init(&env);
        env
    }

    #[test]
    fn every_query_builtin_declares_the_fields_it_emits() {
        let env = registered();
        for name in ["ls", "ps", "du", "df", "doctor", "files", "git"] {
            let contract = env.builtin_contract(name);
            assert!(contract.query, "{name} is a query");
            assert!(contract.schema.is_some(), "{name} declares a schema");
        }
    }

    #[test]
    fn a_producer_declares_the_fields_its_records_carry() {
        let env = registered();
        let fields = (env.builtin_contract("du").schema.expect("du schema"))(&[]);
        assert_eq!(fields, DU);
        let fields = (env.builtin_contract("ls").schema.expect("ls schema"))(&words(&["-a"]));
        assert!(fields.contains(&"size"));
        assert!(fields.contains(&"name"));
    }

    #[test]
    fn git_resolves_its_fields_from_the_subcommand() {
        let env = registered();
        let schema = env.builtin_contract("git").schema.expect("git schema");
        assert_eq!(schema(&words(&["status"])), GIT_STATUS);
        assert_eq!(schema(&words(&["branch"])), GIT_BRANCH);
        assert_eq!(schema(&words(&["head"])), GIT_HEAD);
        assert_eq!(schema(&words(&["log", "5"])), GIT_LOG);
    }

    #[test]
    fn a_contract_without_a_schema_offers_nothing() {
        let env = registered();
        assert!(env.builtin_contract("grep").schema.is_none());
        assert!(env.builtin_contract("echo").schema.is_none());
    }

    #[test]
    fn a_shadowed_builtin_keeps_its_own_grammar_and_its_schema() {
        // Shadowing replaces the contract, so the schema pass must run on the
        // contract it leaves behind rather than on a stale copy.
        let env = registered();
        let contract = env.builtin_contract("du");
        assert!(contract.accepts.is_some(), "du owns its arguments");
        assert_eq!((contract.schema.expect("du schema"))(&[]), DU);
    }
}
