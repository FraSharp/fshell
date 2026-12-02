// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::span::Span;
use fshell_core::theme::Theme;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, Positional, Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

fn theme_config_dir() -> std::path::PathBuf {
    fshell_engine::config_dir().unwrap_or_else(|| std::path::PathBuf::from("."))
}

const NAME: Positional = Positional {
    name: "NAME",
    kind: ValueKind::Text,
    description: "A built-in theme or a TOML file in the themes directory",
    required: true,
};

const fn subcommand(
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    positionals: &'static [Positional],
) -> CommandSpec {
    CommandSpec {
        name,
        aliases,
        summary,
        description: "",
        notes: "",
        signature: Signature {
            positionals,
            ..Signature::NONE
        },
        examples: &[],
        related: &[],
        contract: Contract::NONE,
    }
}

pub static THEME: CommandSpec = CommandSpec {
    name: "theme",
    aliases: &[],
    summary: "Show, list and switch colour themes",
    description: "Themes colour the syntax highlighting, prompt status and widgets. \
        They are the built-in ones and the TOML files in the `themes` directory \
        of the configuration directory. Without a subcommand `theme` names the \
        active one.",
    notes: "",
    signature: Signature {
        subcommands: &[
            subcommand("show", &["current"], "The active theme's name", &[]),
            subcommand("list", &["ls"], "Every available theme", &[]),
            CommandSpec {
                signature: Signature {
                    flags: &[Flag::switch(
                        "save",
                        Some('s'),
                        Some("save"),
                        "Also save it as the theme of later interactive shells",
                    )],
                    positionals: &[NAME],
                    ..Signature::NONE
                },
                ..subcommand("set", &[], "Switch to a theme", &[NAME])
            },
            subcommand(
                "preview",
                &[],
                "Use a theme until the next command",
                &[NAME],
            ),
            subcommand(
                "export",
                &[],
                "A theme, the active one by default, as TOML",
                &[Positional {
                    required: false,
                    ..NAME
                }],
            ),
            subcommand(
                "diff",
                &[],
                "The colours two themes set differently",
                &[
                    NAME,
                    Positional {
                        name: "OTHER",
                        ..NAME
                    },
                ],
            ),
        ],
        subcommand_optional: true,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "theme set nord",
            explanation: "Switch to nord, in this and every new shell.",
        },
        Example {
            input: "theme export nord",
            explanation: "Nord's colours as TOML, a start for a theme of your own.",
        },
    ],
    related: &["prompt", "config"],
    contract: Contract::NONE,
};

pub fn theme_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let Some(sub) = args.subcommand() else {
        let theme = env.active_theme();
        return send_string(tx, &format!("Active theme: {}", theme.name));
    };
    let names: Vec<String> = sub.operands().iter().map(Val::to_text).collect();
    let load = |name: &str| Theme::load(name, &theme_config_dir()).map_err(|e| e.to_string());
    match (sub.spec().name, names.as_slice()) {
        ("show", _) => send_string(tx, &env.active_theme().name),
        ("list", _) => {
            let names = Theme::available(&theme_config_dir());
            tokio::spawn(async move {
                for name in names {
                    let theme = PipelinePayload::Data(Arc::new(Val::String(name)));
                    if tx.send(theme).await.is_err() {
                        break;
                    }
                }
            });
            Ok(())
        }
        ("set", [name]) => {
            env.set_option("theme", &Val::String(name.clone()))?;
            if sub.flag("save") {
                crate::cmd::config::save_options(env, &["theme".to_string()])?;
            }
            send_string(tx, &format!("Theme set to: {name}"))
        }
        ("preview", [name]) => {
            env.preview_theme(Arc::new(load(name)?));
            send_string(
                tx,
                &format!("Previewing theme: {name} (reverts on next command)"),
            )
        }
        ("export", [name]) => send_string(tx, &theme_to_toml(&load(name)?)),
        ("export", _) => send_string(tx, &theme_to_toml(&env.active_theme())),
        ("diff", [first, second]) => send_string(tx, &diff_themes(&load(first)?, &load(second)?)),
        (name, _) => Err(format!("theme: `{name}` is declared but not handled").into()),
    }
}

fn send_string(tx: PipeSender, s: &str) -> Result<(), Diagnostic> {
    let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(s.to_string()))));
    Ok(())
}

fn theme_to_toml(theme: &Theme) -> String {
    toml_edit::ser::to_string(theme).unwrap_or_default()
}

fn diff_themes(t1: &Theme, t2: &Theme) -> String {
    let mut diffs = Vec::new();

    macro_rules! diff_field {
        ($label:expr, $a:expr, $b:expr) => {
            if $a != $b {
                diffs.push(format!("  {}: {:?} → {:?}", $label, $a, $b));
            }
        };
    }

    diff_field!("syntax.keyword", t1.syntax.keyword, t2.syntax.keyword);
    diff_field!("syntax.builtin", t1.syntax.builtin, t2.syntax.builtin);
    diff_field!("syntax.variable", t1.syntax.variable, t2.syntax.variable);
    diff_field!("syntax.string", t1.syntax.string, t2.syntax.string);
    diff_field!("syntax.comment", t1.syntax.comment, t2.syntax.comment);
    diff_field!("status.ok", t1.status.ok, t2.status.ok);
    diff_field!("status.error", t1.status.error, t2.status.error);
    diff_field!("widgets.border", t1.widgets.border, t2.widgets.border);
    diff_field!("widgets.title", t1.widgets.title, t2.widgets.title);
    diff_field!(
        "chrome.background",
        t1.chrome.background,
        t2.chrome.background
    );

    if diffs.is_empty() {
        format!("No differences between '{}' and '{}'", t1.name, t2.name)
    } else {
        let header = format!("Differences between '{}' and '{}' :\n", t1.name, t2.name);
        header + &diffs.join("\n")
    }
}
