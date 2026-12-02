// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::error::BuiltinError;
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, OptionSyntax, Positional, Shadowing,
    Signature, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

/// Render one exported variable. The `env` map's key set is the export
/// attribute; a key's current value is the shell variable's when it has one,
/// and the map's own value otherwise. `Val::Null` marks a name exported while
/// it has no value, so it is absent from the environment a child would see.
fn show_env_vars(env: &Env, tx: PipeSender) -> Result<(), Diagnostic> {
    env.enforce_capability("env", CapAction::ReadEnv("*".to_string()))?;
    env.ensure_env_populated();
    let entries: Vec<(String, String)> = {
        let vars = env.vars.read();
        if let Some(Val::Map(env_map)) = vars.get("env") {
            env_map
                .iter()
                .filter_map(|(k, inherited)| {
                    let value = vars.get(k.as_str()).unwrap_or(inherited);
                    if matches!(value, Val::Null) {
                        return None;
                    }
                    Some((k.to_string(), val_to_text(value)))
                })
                .collect()
        } else {
            std::env::vars().collect()
        }
    };

    tokio::spawn(async move {
        for (key, value) in entries {
            let mut map = fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            map.insert(ustr::ustr("key"), Val::String(key));
            map.insert(ustr::ustr("value"), Val::String(value));
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::Map(map))))
                .await;
        }
    });

    Ok(())
}

fn val_to_text(value: &Val) -> String {
    match value {
        Val::String(s) => s.clone(),
        Val::Int(i) => i.to_string(),
        Val::Float(f) => f.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

pub static EXPORT: CommandSpec = CommandSpec {
    name: "export",
    aliases: &[],
    summary: "Export variables to the environment of commands",
    description: "Sets and exports each `NAME=VALUE` (also written `NAME = VALUE` or \
        `NAME= VALUE`), or marks a bare NAME for export so that its value, now or \
        once assigned, reaches the commands the shell runs. Without arguments it \
        lists the exported environment, as `env` does.",
    notes: "",
    signature: Signature {
        flags: &[Flag::switch(
            "universal",
            Some('U'),
            Some("universal"),
            "Also save the variables so every new shell starts with them",
        )],
        rest: Some(Positional {
            name: "ASSIGNMENT",
            kind: ValueKind::Any,
            description: "",
            required: false,
        }),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "export EDITOR=vim",
            explanation: "Commands started from now on see EDITOR=vim.",
        },
        Example {
            input: "export -U PATH=\"$HOME/bin:$PATH\"",
            explanation: "Prepend ~/bin to PATH here and in every new shell.",
        },
    ],
    related: &["env", "unset", "set"],
    contract: Contract {
        // POSIX `export` rejects `-U`, so the invocation is native's.
        native_extensions: &["universal"],
        ..Contract::NONE
    },
};

pub fn export_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let universal = args.flag("universal");
    let words = args.rest();
    if words.is_empty() {
        return show_env_vars(env, tx);
    }
    env.ensure_env_populated();

    let mut i = 0;
    while i < words.len() {
        let Val::String(word) = &words[i] else {
            return Err(BuiltinError::InvalidArgument {
                cmd: "export".to_string(),
                arg: format!("{:?}", words[i]),
                span: None,
            }
            .into());
        };
        if let Some(error) =
            fshell_engine::reserved_variable(word.split('=').next().unwrap_or(word))
        {
            return Err(error);
        }
        if let Some((key, text)) = word.split_once('=') {
            // `NAME=` with a following word is the spaced form `NAME= value`;
            // otherwise an empty value is the literal `NAME=`.
            let value = if text.is_empty() && i + 1 < words.len() {
                i += 2;
                words[i - 1].clone()
            } else {
                i += 1;
                Val::String(text.to_string())
            };
            set_exported(env, key, value, universal)?;
        } else if i + 2 < words.len() && matches!(&words[i + 1], Val::String(eq) if eq == "=") {
            // `NAME = value`
            set_exported(env, word, words[i + 2].clone(), universal)?;
            i += 3;
        } else if i + 1 < words.len()
            && let Val::String(next) = &words[i + 1]
            && let Some(text) = next.strip_prefix('=')
        {
            // `NAME ="value"`
            set_exported(env, word, Val::String(text.to_string()), universal)?;
            i += 2;
        } else {
            // A bare name is an export mark with no value, as in POSIX:
            // `export FOO` leaves FOO unset, and a later assignment exports it.
            if word.is_empty() {
                return Err(BuiltinError::InvalidArgument {
                    cmd: "export".to_string(),
                    arg: "empty key".to_string(),
                    span: None,
                }
                .into());
            }
            env.enforce_capability("export", CapAction::WriteEnv(word.clone()))?;
            let had_value = env.export_existing_var(word);
            if universal
                && had_value
                && let Some(value) = env.vars.read().get(word.as_str()).cloned()
            {
                env.save_exported_env_var(word, value)
                    .map_err(|e| format!("export: failed to persist '{}': {}", word, e))?;
            }
            i += 1;
        }
    }
    Ok(())
}

fn set_exported(env: &Env, key: &str, value: Val, universal: bool) -> Result<(), Diagnostic> {
    if key.is_empty() {
        return Err(BuiltinError::InvalidArgument {
            cmd: "export".to_string(),
            arg: "empty key".to_string(),
            span: None,
        }
        .into());
    }
    env.enforce_capability("export", CapAction::WriteEnv(key.to_string()))?;
    env.set_exported_var(key, value.clone());
    if universal {
        env.save_exported_env_var(key, value)
            .map_err(|e| format!("export: failed to persist '{}': {}", key, e))?;
    }
    Ok(())
}

pub static ENV: CommandSpec = CommandSpec {
    name: "env",
    aliases: &[],
    summary: "List the exported environment",
    description: "Emits one record per exported variable, with its `key` and \
        `value`. Running a command in a modified environment \
        (`env FOO=1 cmd`) is the `env` utility's.",
    notes: "",
    signature: Signature::NONE,
    examples: &[Example {
        input: "env | filter key == \"PATH\"",
        explanation: "The record for PATH.",
    }],
    related: &["export"],
    contract: Contract {
        shadows: Some(Shadowing::NONE),
        ..Contract::NONE
    },
};

pub fn env_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    show_env_vars(env, tx)
}
