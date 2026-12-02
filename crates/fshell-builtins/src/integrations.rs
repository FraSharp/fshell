// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![allow(clippy::result_large_err)]

//! Integrations with direnv and fzf: wired into the shell's own hooks and key
//! bindings instead of evaluating the scripts those tools print.

use fshell_core::Diagnostic;
use fshell_core::span::Span;
use fshell_engine::command::{Arguments, CommandSpec, Contract, Signature};
use fshell_engine::{Env, PipeSender, PipeStream, register_hook};

pub static DIRENV_INIT: CommandSpec = CommandSpec {
    name: "direnv_init",
    aliases: &[],
    summary: "Apply direnv on every directory change",
    description: "Hooks `eval_direnv` to `chpwd` and `precmd`, so the environment direnv \
        allows for a directory is applied whenever the shell enters it.",
    notes: "",
    signature: Signature::NONE,
    examples: &[],
    related: &["eval_direnv", "hook"],
    contract: Contract::NONE,
};

pub fn direnv_init_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    _out: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    register_hook("chpwd", "eval_direnv", env).map_err(Diagnostic::from)?;
    register_hook("precmd", "eval_direnv", env).map_err(Diagnostic::from)?;
    Ok(())
}

pub static FZF_INIT: CommandSpec = CommandSpec {
    name: "fzf_init",
    aliases: &[],
    summary: "Bind the fzf key shortcuts",
    description: "Binds, in the emacs keymap, Ctrl-T to pick a file with fzf, Alt-C to pick a \
        directory to change to, and Ctrl-R to search the history interactively.",
    notes: "",
    signature: Signature::NONE,
    examples: &[],
    related: &["bind"],
    contract: Contract::NONE,
};

pub fn fzf_init_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    _out: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let mut reg = env.keybindings.write();
    reg.bind_forced(
        fshell_engine::keybindings::KeyMapMode::Emacs,
        "ctrl-t",
        fshell_engine::keybindings::KeyAction::Widget("fzf-file-widget".to_string()),
        "fzf_init restores the chord fzf claims over transpose-chars",
    )
    .map_err(|error| Diagnostic::from(error.to_string()))?;
    reg.bind_forced(
        fshell_engine::keybindings::KeyMapMode::Emacs,
        "alt-c",
        fshell_engine::keybindings::KeyAction::Widget("fzf-cd-widget".to_string()),
        "fzf_init restores the chord fzf claims over capitalize-word",
    )
    .map_err(|error| Diagnostic::from(error.to_string()))?;
    reg.bind_forced(
        fshell_engine::keybindings::KeyMapMode::Emacs,
        "ctrl-r",
        fshell_engine::keybindings::KeyAction::Widget("interactive-history-search".to_string()),
        "fzf_init restores the history search its description promises",
    )
    .map_err(|error| Diagnostic::from(error.to_string()))?;
    Ok(())
}
