// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The curated crate-local replacement families each library package
//! contributes, and the package-to-family manifest over them.

/// Crate-local replacement families exercised by the portable library slice.
/// Each fragment is a nextest `test()` substring filter and must match at least
/// one listed, non-ignored test; [`crate::validate_library_listing`] enforces
/// that.
const POSIX_LIBRARY_FAMILIES: &[&str] = &[
    "eval::tests::builtin_output_",
    "expand::field_boundaries::",
    "expand::substitution_bytes::",
    "expand::bad_substitution::",
    "bridge::subshell_bindings::",
    "positional::ownership::",
    "eval::argument_iteration::",
    "posix_builtins::shift::argument_updates::",
    "eval::capture_transport::",
    "eval::redirection_ownership::",
    "eval::exit_trap_status::",
];
const CORE_LIBRARY_FAMILIES: &[&str] = &[
    "diagnostic::model::tests::",
    "linter::tests::",
    "parser::stmt::command_locations::",
    "prompt_config::tests::",
];
/// The lowered program's contract: a word keeps its fragments and their
/// quoting, a redirection without a source records why, a program and a plan
/// survive serialization, and lowered word properties do too.
const IR_LIBRARY_FAMILIES: &[&str] = &[
    "word::tests::",
    "redir::tests::",
    "program::tests::",
    "plan::tests::",
];
const ENGINE_LIBRARY_FAMILIES: &[&str] = &[
    "pipeline_completion::",
    "pipeline::expression_diagnostics::",
    // Which words the "command not found" message reports missing, and the
    // correction it offers.
    "pipeline::not_found::",
    // The POSIX `read` builtin's line splitting moved into the shared
    // descriptor helpers, and its tests moved with it.
    "read_input::tests::",
    // Login detection, the settings file's entries and atomic replacement,
    // and which login profiles a login shell sources.
    "login::tests::",
    "settings::tests::",
    "startup::tests::",
    // Signal names and numbers in every spelling `kill` and `trap` accept.
    "signals::tests::",
    // Which editor `$VISUAL`, `$EDITOR` and the fallback name, and how the
    // value splits into a program and its arguments.
    "editor::tests::",
    // The utility shims are never replaced, and the utility a shim hands a
    // command line to is neither a shim nor the shell itself.
    "multicall::tests::",
    // A script is trusted only by the SHA-256 digest of its exact text.
    "tests::tests::test_cryptographic_trust_profiles",
    // How a table's columns are fitted, and the renderer's bounded and natural
    // widths.
    "table::tests::",
    // How a value, a single record, a record table and a listing are written:
    // the shapes a table gives way through, the size, count and percentage
    // cells it writes, and the form a listing keeps through the stages after
    // it.
    "presentation::tests::",
    // How help and usage are laid out at a width: the reading order, the
    // wrapping that never splits a word, and the column a row starts at.
    "command::tests::",
    // The undo journal publishes entries atomically, keeps a seal from reading
    // a staged entry, and clears staged files when it seals.
    "undo::tests::",
];
/// The line editor's own models: what a keystroke does to a list whose rows the
/// widget windows, how a scroll offset is clamped, what a click on the prompt
/// points at, how terminal output is highlighted, styled and captured as text,
/// how text measures and truncates, what a command's signature hint shows, how
/// the prompt renders (its segments and which ones it hides, the jobs count and
/// cargo-run badge, the git-status service and watcher, and the `ftui::prompt`
/// widget that the same `prompt::tests::` substring selects), and the prompt
/// customizer's model: its undo history, moving a selected segment, and its
/// style toggles.
const REPL_LIBRARY_FAMILIES: &[&str] = &[
    "autocomplete::custom::tests::",
    "autocomplete::field_completion_tests::",
    "fixes::",
    "format::tests::",
    "ftui::ansi::tests::",
    "ftui::buffer::tests::",
    "ftui::capture::tests::",
    "ftui::click::tests::",
    "ftui::history_explorer::tests::",
    "ftui::render::tests::",
    "ftui::width::tests::",
    "highlighter::tests::",
    "hinter::tests::",
    "prompt::tests::",
    "prompt_customizer::tests::",
    "tui::lens::tests::",
    "tui::components::scrollable_pane::tests::",
];

/// The binary's own command line, start-up state handoff and panic report.
/// A family selects every test whose path contains it, so `tests::` takes in
/// `cli::tests::` too.
const SHELL_LIBRARY_FAMILIES: &[&str] = &["tests::"];

/// The record fields each query builtin declares; text operations' character
/// counting and line framing; the frecency database's ranking, filtering and
/// capacity; the conversion of a `u64` quantity to the `i64` a value holds.
const BUILTINS_LIBRARY_FAMILIES: &[&str] = &[
    "schema::tests::",
    "string_ops::tests::",
    "cmd::frecency::tests::",
    "cmd::fs::tests::",
    // A command's help rendered from its specification, and when it pages.
    "help::tests::",
    "cmd::chart::tests::",
    "utils::tests::",
];

/// The ledger's schema, migration, connection settings and queries.
const HISTORY_LIBRARY_FAMILIES: &[&str] = &["store::tests::"];

/// The escape sequences fshell writes, byte for byte.
const TTY_LIBRARY_FAMILIES: &[&str] = &["ansi::tests::"];

/// The inline renderer's mapping between surface cells and terminal cells.
const TERMINAL_LIBRARY_FAMILIES: &[&str] = &["backend::tests::"];

/// Package-to-family manifest consumed by both the runner guard and the
/// orchestration fault probe.
pub fn guarded_library_families() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        ("fshell-posix", POSIX_LIBRARY_FAMILIES),
        ("fshell-core", CORE_LIBRARY_FAMILIES),
        ("fshell-ir", IR_LIBRARY_FAMILIES),
        ("fshell-engine", ENGINE_LIBRARY_FAMILIES),
        ("fshell-history", HISTORY_LIBRARY_FAMILIES),
        ("fshell-repl", REPL_LIBRARY_FAMILIES),
        ("fshell-builtins", BUILTINS_LIBRARY_FAMILIES),
        ("fshell", SHELL_LIBRARY_FAMILIES),
        ("fshell-tty", TTY_LIBRARY_FAMILIES),
        ("fshell-terminal", TERMINAL_LIBRARY_FAMILIES),
    ]
}
