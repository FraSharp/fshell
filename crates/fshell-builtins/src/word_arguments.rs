// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Builtins registered without a specification whose arguments are shell
//! words. A specified builtin declares this in its contract instead.

use fshell_engine::Env;

/// Builtins whose arguments are shell words — paths, flags and names — and
/// so reach them as text even when they look like numbers (`ls -1`,
/// `cd 2024`).
const WORD_ARGUMENTS: &[&str] = &[
    "cd", "dirs", "extract", "files", "hash", "ls", "pushd", "type", "z",
];

/// Mark each registered word-taking builtin's contract.
pub(crate) fn register(env: &Env) {
    for name in WORD_ARGUMENTS {
        if env.get_builtin(name).is_none() && env.get_async_builtin(name).is_none() {
            continue;
        }
        let mut contract = env.builtin_contract(name);
        contract.word_arguments = true;
        env.set_builtin_contract(name, contract);
    }
}
