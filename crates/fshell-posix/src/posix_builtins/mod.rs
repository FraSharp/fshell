// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

pub mod alias;
pub mod cd;
pub mod command;
pub mod getopts;
pub mod hash;
pub mod read_cmd;
pub mod shift;
pub mod test_builtin;
pub mod type_cmd;
pub mod umask;
pub mod unalias;

pub use getopts::getopts_posix;
pub use read_cmd::read_posix;
pub use shift::{set_posix, shift_posix};
pub use test_builtin::eval_test_expr;
pub use type_cmd::type_posix;

/// What a builtin wrote: standard output, the diagnostics for standard error,
/// and the status it leaves with.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub status: i32,
    pub stdout: String,
    pub diagnostics: Vec<String>,
}

impl From<(i32, String)> for Output {
    fn from((status, diagnostic): (i32, String)) -> Self {
        Self {
            status,
            diagnostics: vec![diagnostic],
            ..Self::default()
        }
    }
}

/// The status and diagnostic for an option a utility's grammar does not
/// admit, named as it was typed.
pub fn invalid_option(command: &str, option: &str) -> (i32, String) {
    (2, format!("{command}: {option}: invalid option"))
}
