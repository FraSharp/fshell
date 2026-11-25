// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The record fields each query builtin emits.
//!
//! A contract's schema lists every field a record of the builtin may carry,
//! with the kind of value it holds. Completion offers them
//! (`ls | filter <TAB>`), a pipeline that names a field outside them is
//! rejected before it runs, and a table writes each value the way its kind
//! says, so a list must never miss a field the builtin emits.
//!
//! A kind is what the value means, not the type it is stored in: `size` is
//! bytes and `pid` a count although both are integers, `cpu` is a percentage
//! although it is a float. Where no kind describes a field, it is [`Text`].
//!
//! [`Text`]: fshell_engine::Kind::Text

use fshell_core::Val;
use fshell_engine::command::Invocation;
use fshell_engine::{Field, Kind, Kind::*};

/// One field of a schema, so a schema stays one field a line.
const fn field(name: &'static str, kind: Kind) -> Field {
    Field::new(name, kind)
}

const LS: &[Field] = &[
    field("directory", Text),
    field("inode", Count),
    field("name", Path),
    field("depth", Count),
    field("type", Text),
    field("size", Bytes),
    field("last_modified", DateTime),
    field("permissions", Text),
    field("git_status", Text),
    field("is_executable", Bool),
    field("is_symlink", Bool),
];
/// The long form adds what its ownership columns and a symbolic link's target
/// need.
const LS_LONG: &[Field] = &[
    field("directory", Text),
    field("inode", Count),
    field("name", Path),
    field("depth", Count),
    field("type", Text),
    field("size", Bytes),
    field("last_modified", DateTime),
    field("permissions", Text),
    field("git_status", Text),
    field("is_executable", Bool),
    field("is_symlink", Bool),
    field("target", Text),
    field("links", Count),
    field("owner", Text),
    field("group", Text),
];
const PS: &[Field] = &[
    field("pid", Count),
    field("ppid", Count),
    field("user", Text),
    field("cpu", Percent),
    field("rss", Kibibytes),
    field("vsize", Bytes),
    field("state", Text),
    field("command", Text),
    field("args", Text),
    field("comm", Text),
    field("nice", Count),
];
const DU: &[Field] = &[
    field("path", Path),
    field("type", Text),
    field("size", Bytes),
    field("own", Bytes),
    field("files", Count),
    field("dirs", Count),
    field("size_human", Text),
];
/// `-k` and `-b` name the unit their numbers are in, so the record view shows
/// the byte counts as they are rather than humanising the unit away.
const DU_EXACT: &[Field] = &[
    field("path", Path),
    field("type", Text),
    field("size", Count),
    field("own", Count),
    field("files", Count),
    field("dirs", Count),
    field("size_human", Text),
];
const DF: &[Field] = &[
    field("filesystem", Path),
    field("mount", Path),
    field("type", Text),
    field("size", Bytes),
    field("used", Bytes),
    field("available", Bytes),
    field("use_percent", CapacityPercent),
    field("inodes", Count),
    field("inodes_used", Count),
    field("inodes_free", Count),
    field("inode_percent", CapacityPercent),
    field("read_only", Bool),
];
const DOCTOR: &[Field] = &[
    field("check", Text),
    field("status", Text),
    field("detail", Text),
    field("hint", Text),
];
const FILES: &[Field] = &[
    field("name", Path),
    field("path", Path),
    field("extension", Text),
    field("type", Text),
    field("size", Bytes),
    field("last_modified", DateTime),
];
const GIT_STATUS: &[Field] = &[
    field("path", Path),
    field("status", Text),
    field("staged", Text),
    field("worktree", Text),
];
// `git` keeps the cells it has always written, so the numbers it reports
// stay text rather than being grouped like the counts of `ps` and `df`.
const GIT_BRANCH: &[Field] = &[
    field("name", Text),
    field("current", Bool),
    field("ahead", Text),
    field("behind", Text),
    field("oid", Text),
    field("short", Text),
];
const GIT_HEAD: &[Field] = &[
    field("branch", Text),
    field("label", Text),
    field("oid", Text),
    field("short", Text),
    field("detached", Bool),
];
const GIT_LOG: &[Field] = &[
    field("oid", Text),
    field("short", Text),
    field("author", Text),
    field("email", Text),
    field("time", DateTime),
    field("subject", Text),
    field("message", Text),
    field("parents", Text),
];

const OUT_LIST: &[Field] = &[
    field("number", Count),
    field("id", Count),
    field("command", Text),
    field("items", Count),
    field("size", Bytes),
];
const UNDO_LIST: &[Field] = &[
    field("command", Text),
    field("files", Text),
    field("changed", Text),
];
const COMPLETE_RULES: &[Field] = &[
    field("command", Text),
    field("kind", Text),
    field("context", Text),
    field("name", Text),
    field("description", Text),
    field("choices", Text),
];
const SELF_INFO: &[Field] = &[
    field("exe", Path),
    field("pid", Count),
    field("version", Text),
    field("full_version", Text),
    field("build_datetime", Text),
    field("build_datetime_iso", Text),
    field("build_timestamp", Text),
    field("git_commit", Text),
    field("profile", Text),
    field("argv0", Path),
];
const CAPS_HELD: &[Field] = &[field("index", Count), field("capability", Text)];
const BIND_WIDGETS: &[Field] = &[
    field("widget", Text),
    field("category", Text),
    field("emacs", Text),
    field("vi", Text),
    field("description", Text),
];
const BIND_BINDINGS: &[Field] = &[
    field("chord", Text),
    field("kind", Text),
    field("action", Text),
    field("mode", Text),
];

pub(crate) fn ls_schema(args: &[Val]) -> Option<&'static [Field]> {
    if asks_for_details(args) {
        Some(LS_LONG)
    } else {
        Some(LS)
    }
}

/// Whether the arguments ask for the long form (`-l` or `-v`), including a
/// cluster such as `-la`.
fn asks_for_details(args: &[Val]) -> bool {
    for arg in args {
        let word = arg.to_text();
        if word == "--" {
            return false;
        }
        if let Some(long) = word.strip_prefix("--") {
            if long == "long" || long == "verbose" {
                return true;
            }
        } else if let Some(shorts) = word.strip_prefix('-')
            && !shorts.starts_with('-')
            && shorts.chars().any(|short| short == 'l' || short == 'v')
        {
            return true;
        }
    }
    false
}

pub(crate) fn ps_schema(_args: &[Val]) -> Option<&'static [Field]> {
    Some(PS)
}

pub(crate) fn du_schema(args: &[Val]) -> Option<&'static [Field]> {
    Some(if asks_for_exact_units(args) {
        DU_EXACT
    } else {
        DU
    })
}

/// Whether `du` was given `-k` or `-b`, including a cluster such as `-ak`.
fn asks_for_exact_units(args: &[Val]) -> bool {
    matches!(
        crate::cmd::du::DU.parse(args),
        Ok(Invocation::Run(arguments))
            if matches!(arguments.text("units"), Some("kibi" | "bytes"))
    )
}

pub(crate) fn df_schema(_args: &[Val]) -> Option<&'static [Field]> {
    Some(DF)
}

pub(crate) fn doctor_schema(_args: &[Val]) -> Option<&'static [Field]> {
    Some(DOCTOR)
}

pub(crate) fn files_schema(_args: &[Val]) -> Option<&'static [Field]> {
    Some(FILES)
}

/// `git`'s fields depend on the subcommand it was asked for; any other
/// subcommand is the utility's, whose output has no fields.
pub(crate) fn git_schema(args: &[Val]) -> Option<&'static [Field]> {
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
pub(crate) fn out_schema(args: &[Val]) -> Option<&'static [Field]> {
    args.iter()
        .any(|arg| matches!(arg.to_text().as_str(), "--list" | "-l"))
        .then_some(OUT_LIST)
}

/// `complete` emits its rules when it lists them, and nothing otherwise.
pub(crate) fn complete_schema(_args: &[Val]) -> Option<&'static [Field]> {
    Some(COMPLETE_RULES)
}

/// `self --info` emits a record; the other forms emit a scalar.
pub(crate) fn self_schema(args: &[Val]) -> Option<&'static [Field]> {
    args.iter()
        .any(|arg| matches!(arg.to_text().as_str(), "--info" | "--structured" | "--json"))
        .then_some(SELF_INFO)
}

/// `caps-audit list` emits the capabilities held; the log is text.
pub(crate) fn caps_audit_schema(args: &[Val]) -> Option<&'static [Field]> {
    (args.first().map(Val::to_text).as_deref() == Some("list")).then_some(CAPS_HELD)
}

/// `bind --widgets` lists widgets; otherwise `bind` shows bindings.
pub(crate) fn bind_schema(args: &[Val]) -> Option<&'static [Field]> {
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
pub(crate) fn undo_schema(args: &[Val]) -> Option<&'static [Field]> {
    args.iter()
        .any(|arg| matches!(arg.to_text().as_str(), "--list" | "-l"))
        .then_some(UNDO_LIST)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_engine::Env;
    use fshell_engine::presentation::{FieldKinds, TableStyle, render_table_records};
    use ustr::ustr;

    fn words(args: &[&str]) -> Vec<Val> {
        args.iter().map(|a| Val::String((*a).to_string())).collect()
    }

    fn registered() -> Env {
        let env = Env::for_command();
        crate::init(&env);
        env
    }

    /// The fields `name` declares when it is given `args`.
    fn declared(env: &Env, name: &str, args: &[&str]) -> &'static [Field] {
        let schema = env
            .builtin_contract(name)
            .and_then(|contract| contract.schema)
            .unwrap_or_else(|| unreachable!("{name} declares its fields"));
        schema(&words(args)).unwrap_or_else(|| unreachable!("{name} {args:?} fixes its fields"))
    }

    fn kind_of(env: &Env, name: &str, args: &[&str], field: &str) -> Kind {
        declared(env, name, args)
            .iter()
            .find(|declared| declared.name == field)
            .unwrap_or_else(|| unreachable!("{name} does not declare {field}"))
            .kind
    }

    /// The kinds of the fields `name` declares when it is given `args`, by the
    /// field names a table looks a kind up by.
    fn kinds_of(env: &Env, name: &str, args: &[&str]) -> FieldKinds {
        declared(env, name, args)
            .iter()
            .map(|field| (ustr(field.name), field.kind))
            .collect()
    }

    fn record(fields: &[(&str, Val)]) -> Val {
        let mut map = fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
        for (key, value) in fields {
            map.insert(ustr(key), value.clone());
        }
        Val::Map(map)
    }

    fn text(value: &str) -> Val {
        Val::String(value.into())
    }

    fn style(width: usize) -> TableStyle {
        TableStyle {
            width,
            height: 24,
            unicode: true,
            color: false,
        }
    }

    fn render(records: &[Val], kinds: Option<&FieldKinds>, style: TableStyle) -> String {
        render_table_records(
            records,
            kinds,
            &fshell_core::theme::Theme::default_theme(),
            style,
        )
    }

    /// Every schema a builtin can resolve, with the words that resolve it.
    fn every_schema(env: &Env) -> Vec<(&'static str, &'static [Field])> {
        let mut all = Vec::new();
        for (name, args) in [
            ("ls", &[][..]),
            ("ls", &["-l"][..]),
            ("ps", &[][..]),
            ("du", &[][..]),
            ("df", &[][..]),
            ("doctor", &[][..]),
            ("files", &[][..]),
            ("git", &["status"][..]),
            ("git", &["branch"][..]),
            ("git", &["head"][..]),
            ("git", &["log"][..]),
            ("out", &["--list"][..]),
            ("complete", &[][..]),
            ("self", &["--info"][..]),
            ("caps-audit", &["list"][..]),
            ("bind", &["--widgets"][..]),
            ("bind", &[][..]),
            ("undo", &["--list"][..]),
        ] {
            all.push((name, declared(env, name, args)));
        }
        all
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
        assert_eq!(
            env.builtin_contract("du")
                .and_then(|c| c.schema)
                .expect("du schema")(&[]),
            Some(DU)
        );
        assert_eq!(
            env.builtin_contract("ls")
                .and_then(|c| c.schema)
                .expect("ls schema")(&words(&["-a"])),
            Some(LS)
        );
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

    /// A field is one name with one kind: a schema that listed a name twice
    /// would offer it twice and write its values two ways.
    #[test]
    fn a_schema_names_each_of_its_fields_once() {
        let env = registered();
        for (name, fields) in every_schema(&env) {
            let mut seen = std::collections::HashSet::new();
            for field in fields {
                assert!(
                    seen.insert(field.name),
                    "{name} declares `{}` twice: {fields:?}",
                    field.name
                );
                assert!(!field.name.is_empty(), "{name} declares an unnamed field");
            }
        }
    }

    /// `ls` renders its records by these names and kinds, and none may change
    /// without changing how a listing looks.
    #[test]
    fn ls_keeps_the_fields_and_kinds_it_renders_with() {
        let env = registered();
        let common = [
            ("directory", Kind::Text),
            ("inode", Kind::Count),
            ("name", Kind::Path),
            ("depth", Kind::Count),
            ("type", Kind::Text),
            ("size", Kind::Bytes),
            ("last_modified", Kind::DateTime),
            ("permissions", Kind::Text),
            ("git_status", Kind::Text),
            ("is_executable", Kind::Bool),
            ("is_symlink", Kind::Bool),
        ];
        assert_eq!(
            declared(&env, "ls", &[])
                .iter()
                .map(|field| (field.name, field.kind))
                .collect::<Vec<_>>(),
            common
        );
        let mut long = common.to_vec();
        long.extend([
            ("target", Kind::Text),
            ("links", Kind::Count),
            ("owner", Kind::Text),
            ("group", Kind::Text),
        ]);
        assert_eq!(
            declared(&env, "ls", &["-l"])
                .iter()
                .map(|field| (field.name, field.kind))
                .collect::<Vec<_>>(),
            long
        );
    }

    /// `git`'s subcommands keep the fields and kinds they render with.
    #[test]
    fn git_keeps_the_fields_and_kinds_it_renders_with() {
        let env = registered();
        for (subcommand, expected) in [
            (
                "status",
                vec![
                    ("path", Kind::Path),
                    ("status", Kind::Text),
                    ("staged", Kind::Text),
                    ("worktree", Kind::Text),
                ],
            ),
            (
                "branch",
                vec![
                    ("name", Kind::Text),
                    ("current", Kind::Bool),
                    ("ahead", Kind::Text),
                    ("behind", Kind::Text),
                    ("oid", Kind::Text),
                    ("short", Kind::Text),
                ],
            ),
            (
                "head",
                vec![
                    ("branch", Kind::Text),
                    ("label", Kind::Text),
                    ("oid", Kind::Text),
                    ("short", Kind::Text),
                    ("detached", Kind::Bool),
                ],
            ),
            (
                "log",
                vec![
                    ("oid", Kind::Text),
                    ("short", Kind::Text),
                    ("author", Kind::Text),
                    ("email", Kind::Text),
                    ("time", Kind::DateTime),
                    ("subject", Kind::Text),
                    ("message", Kind::Text),
                    ("parents", Kind::Text),
                ],
            ),
        ] {
            assert_eq!(
                declared(&env, "git", &[subcommand])
                    .iter()
                    .map(|field| (field.name, field.kind))
                    .collect::<Vec<_>>(),
                expected,
                "git {subcommand}"
            );
        }
    }

    /// A kind names what a value means, not the type it is stored in: `size`
    /// is a quantity of bytes although it is an integer, and `cpu` a
    /// percentage although it is a float.
    #[test]
    fn a_field_declares_the_kind_of_value_it_holds() {
        let env = registered();
        for (builtin, args, field, kind) in [
            ("ps", &[][..], "pid", Kind::Count),
            ("ps", &[][..], "ppid", Kind::Count),
            ("ps", &[][..], "nice", Kind::Count),
            ("ps", &[][..], "cpu", Kind::Percent),
            ("ps", &[][..], "rss", Kind::Kibibytes),
            ("ps", &[][..], "vsize", Kind::Bytes),
            ("ps", &[][..], "command", Kind::Text),
            ("df", &[][..], "mount", Kind::Path),
            ("df", &[][..], "size", Kind::Bytes),
            ("df", &[][..], "used", Kind::Bytes),
            ("df", &[][..], "available", Kind::Bytes),
            ("df", &[][..], "use_percent", Kind::CapacityPercent),
            ("df", &[][..], "inode_percent", Kind::CapacityPercent),
            ("df", &[][..], "inodes", Kind::Count),
            ("df", &[][..], "inodes_used", Kind::Count),
            ("df", &[][..], "inodes_free", Kind::Count),
            ("df", &[][..], "read_only", Kind::Bool),
            ("du", &[][..], "path", Kind::Path),
            ("du", &[][..], "size", Kind::Bytes),
            ("du", &[][..], "own", Kind::Bytes),
            ("du", &[][..], "files", Kind::Count),
            ("du", &[][..], "dirs", Kind::Count),
            ("files", &[][..], "size", Kind::Bytes),
            ("files", &[][..], "last_modified", Kind::DateTime),
            ("out", &["--list"][..], "number", Kind::Count),
            ("out", &["--list"][..], "size", Kind::Bytes),
            ("doctor", &[][..], "status", Kind::Text),
            ("self", &["--info"][..], "pid", Kind::Count),
            ("self", &["--info"][..], "exe", Kind::Path),
            ("caps-audit", &["list"][..], "index", Kind::Count),
        ] {
            assert_eq!(
                kind_of(&env, builtin, args, field),
                kind,
                "{builtin} {field}"
            );
        }
    }

    /// `ls` keeps the rendering it had before fields carried kinds: a name
    /// and a type as text, a size in bytes, a date, flags and the rest.
    #[test]
    fn the_fields_ls_declares_reproduce_its_rendering_exactly() {
        let env = registered();
        let kinds = kinds_of(&env, "ls", &[]);
        let records = vec![record(&[
            ("name", text("LANGUAGE.md")),
            ("type", text("file")),
            ("size", Val::Int(41984)),
            ("last_modified", Val::Null),
            ("permissions", text("-rw-r--r--")),
            ("git_status", text("clean")),
            ("is_executable", Val::Bool(false)),
            ("is_symlink", Val::Bool(true)),
        ])];
        let expected = [
            "╭─────────────┬──────┬───────┬───────────────┬─────────────┬────────────┬───────────────┬────────────╮",
            "│ name        │ type │  size │ last_modified │ permissions │ git_status │ is_executable │ is_symlink │",
            "├─────────────┼──────┼───────┼───────────────┼─────────────┼────────────┼───────────────┼────────────┤",
            "│ LANGUAGE.md │ file │ 41.0K │               │ -rw-r--r--  │ clean      │       ·       │     ✓      │",
            "╰─────────────┴──────┴───────┴───────────────┴─────────────┴────────────┴───────────────┴────────────╯",
        ]
        .join("\n");
        let out = render(&records, Some(&kinds), style(200));
        assert_eq!(out.lines().take(5).collect::<Vec<_>>().join("\n"), expected);
    }

    /// Every field `ls` and each `git` subcommand declares renders exactly as
    /// it does without a kind: those producers keep the tables they had.
    #[test]
    fn the_kinds_of_ls_and_git_reproduce_the_rendering_they_had() {
        let env = registered();
        let time = chrono::DateTime::from_timestamp(1_600_000_000, 0)
            .expect("a commit time is a real instant");
        for (records, kinds) in [
            (
                vec![record(&[
                    ("name", text("LANGUAGE.md")),
                    ("type", text("file")),
                    ("size", Val::Int(41984)),
                    ("last_modified", Val::DateTime(time)),
                    ("permissions", text("-rw-r--r--")),
                    ("git_status", text("clean")),
                    ("is_executable", Val::Bool(true)),
                    ("is_symlink", Val::Bool(false)),
                ])],
                kinds_of(&env, "ls", &[]),
            ),
            (
                vec![record(&[
                    ("path", text("crates/fshell-repl/src/format.rs")),
                    ("status", text("modified")),
                    ("staged", text("")),
                    ("worktree", text("modified")),
                ])],
                kinds_of(&env, "git", &["status"]),
            ),
            (
                vec![record(&[
                    ("name", text("main")),
                    ("current", Val::Bool(true)),
                    ("ahead", Val::Int(1203)),
                    ("behind", Val::Int(4)),
                    ("oid", text("0123456789abcdef0123456789abcdef01234567")),
                    ("short", text("0123456")),
                ])],
                kinds_of(&env, "git", &["branch"]),
            ),
            (
                vec![record(&[
                    ("branch", text("main")),
                    ("label", text("main")),
                    ("oid", text("0123456789abcdef0123456789abcdef01234567")),
                    ("short", text("0123456")),
                    ("detached", Val::Bool(false)),
                ])],
                kinds_of(&env, "git", &["head"]),
            ),
            (
                vec![record(&[
                    ("oid", text("0123456789abcdef0123456789abcdef01234567")),
                    ("short", text("0123456")),
                    ("author", text("Francesco")),
                    ("email", text("f.duca00@gmail.com")),
                    ("time", Val::DateTime(time)),
                    ("subject", text("a commit subject")),
                    ("message", text("a commit body")),
                    ("parents", Val::Int(1)),
                ])],
                kinds_of(&env, "git", &["log"]),
            ),
        ] {
            let declared = render(&records, Some(&kinds), style(200));
            let legacy = render(&records, None, style(200));
            assert_eq!(declared, legacy);
        }
    }
}
