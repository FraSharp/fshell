// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The record fields each query builtin emits.
//!
//! A contract's schema lists every field a record of the builtin may carry.
//! Completion offers them (`ls | filter <TAB>`), and a pipeline that names a
//! field outside them is rejected before it runs, so a list must never miss
//! a field the builtin emits.

use fshell_core::Val;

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
const FILES: &[&str] = &["name", "path", "extension", "type", "size", "last_modified"];
const GIT_STATUS: &[&str] = &["path", "status", "staged", "worktree"];
const GIT_BRANCH: &[&str] = &["name", "current", "ahead", "behind", "oid", "short"];
const GIT_HEAD: &[&str] = &["branch", "label", "oid", "short", "detached"];
const GIT_LOG: &[&str] = &[
    "oid", "short", "author", "email", "time", "subject", "message", "parents",
];

const OUT_LIST: &[&str] = &["number", "id", "command", "items", "size"];
const UNDO_LIST: &[&str] = &["command", "files", "changed"];
const HASH_FILES: &[&str] = &["path", "_hash"];
const COMPLETE_RULES: &[&str] = &[
    "command",
    "kind",
    "context",
    "name",
    "description",
    "choices",
];
const SELF_INFO: &[&str] = &[
    "exe",
    "pid",
    "version",
    "full_version",
    "build_datetime",
    "build_datetime_iso",
    "build_timestamp",
    "git_commit",
    "profile",
    "argv0",
];
const CAPS_HELD: &[&str] = &["index", "capability"];
const BIND_WIDGETS: &[&str] = &["widget", "category", "emacs", "vi", "description"];
const BIND_BINDINGS: &[&str] = &["chord", "kind", "action", "mode"];

pub(crate) fn ls_schema(_args: &[Val]) -> Option<&'static [&'static str]> {
    Some(LS)
}

pub(crate) fn ps_schema(_args: &[Val]) -> Option<&'static [&'static str]> {
    Some(PS)
}

pub(crate) fn du_schema(_args: &[Val]) -> Option<&'static [&'static str]> {
    Some(DU)
}

pub(crate) fn df_schema(_args: &[Val]) -> Option<&'static [&'static str]> {
    Some(DF)
}

pub(crate) fn doctor_schema(_args: &[Val]) -> Option<&'static [&'static str]> {
    Some(DOCTOR)
}

pub(crate) fn files_schema(_args: &[Val]) -> Option<&'static [&'static str]> {
    Some(FILES)
}

/// `git`'s fields depend on the subcommand it was asked for; any other
/// subcommand is the utility's, whose output has no fields.
pub(crate) fn git_schema(args: &[Val]) -> Option<&'static [&'static str]> {
    match args.first().map(Val::to_text).as_deref() {
        Some("branch") => Some(GIT_BRANCH),
        Some("head") => Some(GIT_HEAD),
        Some("log") => Some(GIT_LOG),
        Some("status") => Some(GIT_STATUS),
        _ => None,
    }
}

/// `out --list` lists the kept results; otherwise `out` emits a kept result,
/// whose shape is whatever its command produced.
pub(crate) fn out_schema(args: &[Val]) -> Option<&'static [&'static str]> {
    args.iter()
        .any(|arg| matches!(arg.to_text().as_str(), "--list" | "-l"))
        .then_some(OUT_LIST)
}

/// `hash FILE...` emits a record per file.
pub(crate) fn hash_schema(_args: &[Val]) -> Option<&'static [&'static str]> {
    Some(HASH_FILES)
}

/// `complete` emits its rules when it lists them, and nothing otherwise.
pub(crate) fn complete_schema(_args: &[Val]) -> Option<&'static [&'static str]> {
    Some(COMPLETE_RULES)
}

/// `self --info` emits a record; the other forms emit a scalar.
pub(crate) fn self_schema(args: &[Val]) -> Option<&'static [&'static str]> {
    args.iter()
        .any(|arg| matches!(arg.to_text().as_str(), "--info" | "--structured" | "--json"))
        .then_some(SELF_INFO)
}

/// `caps-audit list` emits the capabilities held; the log is text.
pub(crate) fn caps_audit_schema(args: &[Val]) -> Option<&'static [&'static str]> {
    (args.first().map(Val::to_text).as_deref() == Some("list")).then_some(CAPS_HELD)
}

/// `bind --widgets` lists widgets; otherwise `bind` shows bindings.
pub(crate) fn bind_schema(args: &[Val]) -> Option<&'static [&'static str]> {
    if args
        .iter()
        .any(|arg| matches!(arg.to_text().as_str(), "--widgets" | "--list" | "-l"))
    {
        Some(BIND_WIDGETS)
    } else {
        Some(BIND_BINDINGS)
    }
}

/// `undo --list` lists the steps it can reach; `undo` itself prints lines.
pub(crate) fn undo_schema(args: &[Val]) -> Option<&'static [&'static str]> {
    args.iter()
        .any(|arg| matches!(arg.to_text().as_str(), "--list" | "-l"))
        .then_some(UNDO_LIST)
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
            let contract = env.builtin_contract(name).expect("a specified builtin");
            assert!(contract.query, "{name} is a query");
            assert!(contract.schema.is_some(), "{name} declares a schema");
        }
    }

    #[test]
    fn a_producer_declares_the_fields_its_records_carry() {
        let env = registered();
        let fields = (env
            .builtin_contract("du")
            .and_then(|c| c.schema)
            .expect("du schema"))(&[]);
        assert_eq!(fields, Some(DU));
        let fields = (env
            .builtin_contract("ls")
            .and_then(|c| c.schema)
            .expect("ls schema"))(&words(&["-a"]));
        assert_eq!(fields, Some(LS));
    }

    #[test]
    fn git_resolves_its_fields_from_the_subcommand() {
        let env = registered();
        let schema = env
            .builtin_contract("git")
            .and_then(|c| c.schema)
            .expect("git schema");
        assert_eq!(schema(&words(&["status"])), Some(GIT_STATUS));
        assert_eq!(schema(&words(&["branch"])), Some(GIT_BRANCH));
        assert_eq!(schema(&words(&["head"])), Some(GIT_HEAD));
        assert_eq!(schema(&words(&["log", "5"])), Some(GIT_LOG));
        assert_eq!(schema(&words(&["commit"])), None);
        assert_eq!(schema(&[]), None);
    }

    #[test]
    fn a_contract_without_a_schema_offers_nothing() {
        let env = registered();
        assert!(
            env.builtin_contract("grep")
                .and_then(|c| c.schema)
                .is_none()
        );
        assert!(
            env.builtin_contract("echo")
                .and_then(|c| c.schema)
                .is_none()
        );
    }
}
