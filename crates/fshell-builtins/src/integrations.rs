// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![allow(clippy::result_large_err)]

//! Native integrations for modern CLI ecosystem tools (Starship, Direnv, Zoxide, FZF).
//!
//! Replaces fragile shell eval string scripts (`eval "$(starship init bash)"`) with
//! native, typed in-process engine hooks and fast execution pipelines.

use fshell_core::ShellError;
use fshell_core::Val;
use fshell_engine::command::{Arguments, CommandSpec, Contract, Signature};
use fshell_engine::{Env, PipeSender, PipeStream, register_hook};
use miette::SourceSpan;

pub static DIRENV_INIT: CommandSpec = CommandSpec {
    name: "direnv_init",
    aliases: &[],
    summary: "Apply direnv on every directory change",
    description: "Hooks `eval_direnv` to `chpwd` and `precmd`, so the environment direnv \
        allows for a directory is applied whenever the shell enters it.",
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
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    register_hook("chpwd", "eval_direnv", env).map_err(ShellError::from)?;
    register_hook("precmd", "eval_direnv", env).map_err(ShellError::from)?;
    Ok(())
}

/// `zoxide_init` builtin: registers native chpwd hook to track directories with zoxide.
pub fn zoxide_init_builtin(
    _in_rx: Option<PipeStream>,
    _args: Vec<Val>,
    env: &Env,
    _out: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    register_hook("chpwd", "zoxide_hook", env).map_err(ShellError::from)?;
    Ok(())
}

/// `starship_init` builtin: configures native prompt integration with Starship.
pub fn starship_init_builtin(
    _in_rx: Option<PipeStream>,
    _args: Vec<Val>,
    env: &Env,
    _out: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    register_hook("precmd", "starship_precmd", env).map_err(ShellError::from)?;
    register_hook("preexec", "starship_preexec", env).map_err(ShellError::from)?;
    Ok(())
}

pub static FZF_INIT: CommandSpec = CommandSpec {
    name: "fzf_init",
    aliases: &[],
    summary: "Bind the fzf key shortcuts",
    description: "Binds, in the emacs keymap, Ctrl-T to pick a file with fzf, Alt-C to pick a \
        directory to change to, and Ctrl-R to search the history interactively.",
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
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let mut reg = env.keybindings.write();
    reg.bind(
        fshell_engine::keybindings::KeyMapMode::Emacs,
        "ctrl-t",
        fshell_engine::keybindings::KeyAction::Widget("fzf-file-widget".to_string()),
    )
    .map_err(ShellError::from)?;
    reg.bind(
        fshell_engine::keybindings::KeyMapMode::Emacs,
        "alt-c",
        fshell_engine::keybindings::KeyAction::Widget("fzf-cd-widget".to_string()),
    )
    .map_err(ShellError::from)?;
    reg.bind(
        fshell_engine::keybindings::KeyMapMode::Emacs,
        "ctrl-r",
        fshell_engine::keybindings::KeyAction::Widget("interactive-history-search".to_string()),
    )
    .map_err(ShellError::from)?;
    Ok(())
}
