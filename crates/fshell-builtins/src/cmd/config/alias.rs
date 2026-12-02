// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The `alias` command: definitions, listing, removal and saved aliases.

use super::{SAVE, settings_error};
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, OptionSyntax, Positional,
    Signature, Value, ValueKind,
};
use fshell_engine::settings;
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

/// An expansion as a double-quoted fsh string that reads back unchanged.
fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        if matches!(c, '\\' | '"' | '$' | '{' | '}') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

pub static ALIAS: CommandSpec = CommandSpec {
    name: "alias",
    aliases: &[],
    summary: "Define, show or remove aliases",
    description: "Defines NAME to expand to the words that follow, written `NAME=WORDS`, \
        `NAME = WORDS` or `NAME WORDS`, in this shell, and with `--save` in later \
        interactive shells too; `--save NAME` alone saves an alias already defined. \
        A lone NAME shows its expansion; without arguments every alias is listed. \
        A call's arguments follow the expansion, one word each, quoted so each keeps \
        exactly its text. \
        An alias never replaces a builtin or a function of the same name.",
    notes: include_str!("../../notes/alias.md"),
    signature: Signature {
        flags: &[
            Flag {
                id: "delete",
                short: Some('d'),
                long: Some("delete"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "NAME",
                    kind: ValueKind::Text,
                }),
                description: "Remove the alias NAME; with --save, from later shells too",
            },
            SAVE,
        ],
        rest: Some(Positional {
            name: "DEFINITION",
            kind: ValueKind::Text,
            description: "",
            required: false,
        }),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "alias ll = ls -la",
            explanation: "`ll` now runs `ls -la` in this shell.",
        },
        Example {
            input: "alias --save ll = ls -la",
            explanation: "The same, here and in every later interactive shell.",
        },
        Example {
            input: "alias -d ll --save",
            explanation: "Remove it here and from later shells.",
        },
    ],
    related: &["type"],
    contract: Contract::NONE,
};

pub fn alias_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let save = args.flag("save");
    if let Some(name) = args.text("delete") {
        let removed = env.remove_alias(name).is_some();
        let forgotten = save
            && settings::update(|settings| Ok(settings.remove_alias(name)))
                .map_err(settings_error)?;
        if !removed && !forgotten {
            return Err(Diagnostic::for_code(
                ErrorCode::NotFound,
                format!("alias: {name}: not found"),
            )
            .maybe_with_span(span));
        }
        drop(tx);
        return Ok(());
    }

    let str_args: Vec<String> = args.rest().iter().map(Val::to_text).collect();
    if str_args.is_empty() && !save {
        for (name, expansion) in env.get_all_aliases() {
            let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(format!(
                "alias {name} = {}",
                quote(&expansion)
            )))));
        }
        drop(tx);
        return Ok(());
    }

    // A lone NAME: show its expansion, or with --save save it.
    if str_args.len() <= 1 && str_args.iter().all(|arg| !arg.contains('=')) {
        let Some(name) = str_args.first() else {
            return Err(Diagnostic::for_code(
                ErrorCode::MissingArgument,
                "alias: --save needs the NAME to save",
            )
            .maybe_with_span(span));
        };
        let Some(expansion) = env.get_alias(name) else {
            return Err(Diagnostic::for_code(
                ErrorCode::NotFound,
                format!("alias: {name}: not found"),
            )
            .with_help(format!("Define with `alias {name} = <expansion>`"))
            .maybe_with_span(span));
        };
        if save {
            settings::update(|settings| settings.set_alias(name, &expansion))
                .map_err(settings_error)?;
        } else {
            let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(format!(
                "alias {name} = {}",
                quote(&expansion)
            )))));
        }
        drop(tx);
        return Ok(());
    }

    let definitions = parse_alias_args(&str_args)?;
    for (name, expansion) in &definitions {
        register_alias_entry(name, expansion, env)?;
    }
    if save {
        settings::update(|settings| {
            for (name, expansion) in &definitions {
                settings.set_alias(name, expansion)?;
            }
            Ok(())
        })
        .map_err(settings_error)?;
    }
    drop(tx);
    Ok(())
}

fn strip_quotes(s: &str) -> &str {
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn parse_alias_args(str_args: &[String]) -> Result<Vec<(String, String)>, Diagnostic> {
    let mut results = Vec::new();

    // Check if tokens use lone `=`: e.g. `alias name = expansion ...`
    if str_args.len() >= 3 && str_args[1] == "=" {
        let name = str_args[0].trim();
        let raw_val = str_args[2..].join(" ");
        let val = strip_quotes(raw_val.trim());
        results.push((name.to_string(), val.to_string()));
        return Ok(results);
    }

    let has_eq = str_args.iter().any(|arg| arg.contains('='));
    if has_eq {
        let mut current_name = None;
        let mut current_val_parts: Vec<String> = Vec::new();

        for arg in str_args {
            if let Some(eq_pos) = arg.find('=') {
                if let Some(name) = current_name.take() {
                    let full_val = current_val_parts.join(" ");
                    results.push((name, strip_quotes(full_val.trim()).to_string()));
                    current_val_parts.clear();
                }
                let name = arg[..eq_pos].trim();
                let rest = arg[eq_pos + 1..].trim();
                if name.is_empty() {
                    continue;
                }
                current_name = Some(name.to_string());
                if !rest.is_empty() {
                    current_val_parts.push(rest.to_string());
                }
            } else if current_name.is_some() {
                current_val_parts.push(arg.clone());
            }
        }

        if let Some(name) = current_name {
            let full_val = current_val_parts.join(" ");
            results.push((name, strip_quotes(full_val.trim()).to_string()));
        }

        return Ok(results);
    }

    // Space-separated syntax: `alias name expansion ...`
    if str_args.len() >= 2 {
        let name = str_args[0].trim().to_string();
        let expansion = str_args[1..]
            .iter()
            .filter(|s| s.as_str() != "--force")
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        results.push((name, strip_quotes(expansion.trim()).to_string()));
        return Ok(results);
    }

    Err(
        "alias requires at least 2 arguments or a name=value definition"
            .to_string()
            .into(),
    )
}

fn register_alias_entry(name: &str, expansion: &str, env: &Env) -> Result<(), Diagnostic> {
    if name.is_empty() {
        return Err("alias: name cannot be empty".to_string().into());
    }
    if name.contains(|c: char| c.is_whitespace()) {
        return Err("alias: name cannot contain whitespace".to_string().into());
    }

    let is_loading_init = env
        .is_loading_init_script
        .load(std::sync::atomic::Ordering::SeqCst);
    if !is_loading_init && !env.options.read().quiet_aliases {
        if env.get_builtin(name).is_some() {
            env.render_diagnostic(&Diagnostic::warning(
                ErrorCode::AliasShadowed,
                format!("alias '{name}' shadows builtin; it will be ignored"),
            ));
        }
        if let Some(old_expansion) = env.get_alias(name) {
            env.render_diagnostic(
                &Diagnostic::warning(
                    ErrorCode::AliasRedefined,
                    format!("alias '{name}' redefined: {}", quote(&old_expansion)),
                )
                .with_severity(fshell_core::diagnostic::Severity::Note),
            );
        }
    }

    env.register_alias(name, expansion);
    Ok(())
}
