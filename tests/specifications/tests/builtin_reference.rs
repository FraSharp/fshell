// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The committed built-in reference is generated: every registered command is
//! rendered from its `CommandSpec`, and a builtin without one is listed as a gap.

use fshell_engine::Env;
use fshell_engine::command::reference;
use std::sync::Arc;

const COMMITTED: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/BUILTINS.md"
));

fn registered_environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    fshell_bridge::init(&env);
    env
}

#[test]
fn the_committed_reference_is_what_the_specifications_render() {
    assert_eq!(reference::markdown(&registered_environment()), COMMITTED);
}

/// A builtin registered without a specification answers to a name the
/// reference would otherwise say nothing about, so it is listed as a gap.
#[test]
fn a_builtin_without_a_specification_is_listed_by_name() {
    let env = Env::for_command();
    env.register_builtin("mystery", Arc::new(|_, _, _, _, _| Ok(())));
    let markdown = reference::markdown(&env);
    let listed: Vec<&str> = markdown
        .lines()
        .filter(|line| line.contains("mystery"))
        .collect();
    assert_eq!(listed, ["- `mystery`: no specification"]);
}
