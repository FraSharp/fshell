// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::error::BuiltinError;
use fshell_core::ShellError;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, OptionSyntax, Positional,
    Signature, Value, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload, ShellOptions};
use miette::SourceSpan;
use nu_ansi_term::Color;
use std::sync::Arc;

fn setopt_impl(args: &Arguments, env: &Env, value: bool) -> Result<(), ShellError> {
    for name in args.rest().iter().map(Val::to_text) {
        apply_option(env, &name, &Val::Bool(value))?;
    }
    Ok(())
}

const fn option_names(required: bool) -> Positional {
    Positional {
        name: "OPTION",
        kind: ValueKind::Text,
        description: "",
        required,
    }
}

pub static SETOPT: CommandSpec = CommandSpec {
    name: "setopt",
    aliases: &[],
    summary: "Turn shell options on",
    description: "Turns on each OPTION. Without one it prints the main options and \
        their values. `set -o` lists every boolean option.",
    signature: Signature {
        rest: Some(option_names(false)),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "setopt pipefail",
        explanation: "A pipeline fails when any of its stages does.",
    }],
    related: &["unsetopt", "set", "config"],
    contract: Contract::NONE,
};

pub static UNSETOPT: CommandSpec = CommandSpec {
    name: "unsetopt",
    aliases: &[],
    summary: "Turn shell options off",
    description: "Turns off each OPTION.",
    signature: Signature {
        rest: Some(option_names(true)),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "unsetopt did_you_mean",
        explanation: "Stop suggesting a command for a mistyped one.",
    }],
    related: &["setopt", "set"],
    contract: Contract::NONE,
};

pub fn setopt_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    if args.rest().is_empty() {
        let opts = env.options.read();
        let mut out = String::new();
        out.push_str(&format!(
            "autocd      {}\n",
            if opts.autocd { "on" } else { "off" }
        ));
        out.push_str(&format!(
            "pipefail    {}\n",
            if opts.pipefail { "on" } else { "off" }
        ));
        out.push_str(&format!(
            "notify      {}\n",
            if opts.notify { "on" } else { "off" }
        ));
        out.push_str(&format!(
            "json_auto_parse {}\n",
            if opts.json_auto_parse { "on" } else { "off" }
        ));
        out.push_str(&format!(
            "did_you_mean {}\n",
            if opts.did_you_mean { "on" } else { "off" }
        ));
        out.push_str(&format!(
            "confirm_destructive {}\n",
            if opts.confirm_destructive {
                "on"
            } else {
                "off"
            }
        ));
        out.push_str(&format!(
            "sandbox_all {}\n",
            if opts.sandbox_all { "on" } else { "off" }
        ));
        out.push_str(&format!("sandbox_mode {}", opts.sandbox_mode));
        opts.for_each_count(|name, value| out.push_str(&format!("\n{name} {value}")));
        out.push_str(&format!("\nclear_on_reload {}", opts.clear_on_reload));
        let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(out))));
        return Ok(());
    }

    setopt_impl(&args, env, true)
}

pub fn unsetopt_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    _tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    setopt_impl(&args, env, false)
}

const fn unset_kind(short: char, kind: &'static str, description: &'static str) -> Flag {
    Flag {
        id: "kind",
        short: Some(short),
        long: None,
        aliases: &[],
        value: FlagValue::Set(kind),
        description,
    }
}

pub static UNSET: CommandSpec = CommandSpec {
    name: "unset",
    aliases: &[],
    summary: "Remove variables and functions",
    description: "Removes each NAME as a variable and as a function, or with `-f` \
        only the function.",
    signature: Signature {
        flags: &[
            unset_kind('f', "function", "Remove only functions"),
            unset_kind(
                'v',
                "variable",
                "Remove variables and functions (the default)",
            ),
        ],
        rest: Some(Positional {
            name: "NAME",
            kind: ValueKind::Text,
            description: "",
            required: true,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "unset -f greet",
        explanation: "Remove the function greet, keeping any variable greet.",
    }],
    related: &["export", "set"],
    contract: Contract::NONE,
};

pub fn unset_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    _tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    env.ensure_env_populated();
    let unset_fns_only = args.text("kind") == Some("function");

    for name in args.rest().iter().map(Val::to_text) {
        if unset_fns_only {
            let mut fns = env.fns.write();
            fns.remove(&name);
        } else {
            env.enforce_capability("unset", CapAction::WriteEnv(name.clone()))?;
            env.unset_var(&name);
            // Also remove any function with same name (bash parity: unset without -f removes both)
            let mut fns = env.fns.write();
            fns.remove(&name);
        }
    }
    Ok(())
}

pub fn set_builtin(
    _in_rx: Option<PipeStream>,
    args: Vec<Val>,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    if args.is_empty() {
        return set_list(env, tx);
    }

    if let Val::String(first) = &args[0]
        && (first.starts_with('-') || first.starts_with('+'))
    {
        return set_flags_or_positional(&args, env, tx);
    }

    match args.len() {
        1 => {
            let key = match &args[0] {
                Val::String(s) => s.as_str(),
                _ => {
                    return Err(ShellError::new(
                        ErrorCode::InvalidArgument,
                        "set: key must be a string",
                    )
                    .maybe_with_span(span));
                }
            };
            set_show(key, env, tx)
        }
        _ => {
            let key = match &args[0] {
                Val::String(s) => s.as_str(),
                _ => {
                    return Err(ShellError::new(
                        ErrorCode::InvalidArgument,
                        "set: key must be a string",
                    )
                    .maybe_with_span(span));
                }
            };
            set_apply(key, &args[1..], env)
        }
    }
}

fn set_flags_or_positional(args: &[Val], env: &Env, tx: PipeSender) -> Result<(), ShellError> {
    let mut i = 0;
    let mut positional = Vec::new();
    let mut has_positional_specifier = false;

    while i < args.len() {
        let s = match &args[i] {
            Val::String(s) => s.as_str(),
            other => {
                positional.push(other.clone());
                i += 1;
                continue;
            }
        };

        if s == "--" {
            has_positional_specifier = true;
            for arg in &args[i + 1..] {
                positional.push(arg.clone());
            }
            break;
        } else if s == "-o" || s == "+o" {
            let is_set = s.starts_with('-');
            if i + 1 < args.len()
                && let Val::String(opt_name) = &args[i + 1]
            {
                let mut opts = env.options.write();
                opts.set_bool(opt_name, is_set)
                    .map_err(|e| format!("set: {e}"))?;
                i += 2;
                continue;
            }
            let opts = env.options.read();
            let mut out = String::new();
            opts.for_each_bool(|name, val| {
                out.push_str(&format!("{name:20} {}\n", if *val { "on" } else { "off" }));
            });
            let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(out))));
            return Ok(());
        } else if s.starts_with('-') || s.starts_with('+') {
            let is_set = s.starts_with('-');
            let chars: Vec<char> = s[1..].chars().collect();
            let mut opts = env.options.write();

            for c in chars {
                match c {
                    'e' => opts.errexit = is_set,
                    'x' => opts.xtrace = is_set,
                    'u' => opts.nounset = is_set,
                    'v' => opts.verbose = is_set,
                    'n' => opts.noexec = is_set,
                    'C' => opts.noclobber = is_set,
                    'f' => opts.nullglob = is_set,
                    _ => {
                        return Err(ShellError::invalid_argument(
                            "set",
                            &format!("-{c}"),
                            None,
                        )
                        .with_help("Valid options: -e (errexit) -x (xtrace) -u (nounset) -v (verbose) -n (noexec) -C (noclobber) -f (nullglob)"));
                    }
                }
            }
            i += 1;
        } else {
            positional.push(args[i].clone());
            i += 1;
        }
    }

    if has_positional_specifier || !positional.is_empty() {
        let mut vars = env.vars.write();
        let mut k = 1;
        while vars.remove(&k.to_string()).is_some() {
            k += 1;
        }
        for (idx, val) in positional.iter().enumerate() {
            vars.insert((idx + 1).to_string(), val.clone());
        }
        vars.insert("#".to_string(), Val::Int(positional.len() as i64));
        vars.insert("@".to_string(), Val::List(positional.clone()));
        vars.insert("*".to_string(), Val::List(positional));
    }

    Ok(())
}

fn set_list(env: &Env, tx: PipeSender) -> Result<(), ShellError> {
    let vars = env.vars.read();
    let opts = env.options.read();

    let mut out = String::new();
    opts.for_each_bool(|name, val| {
        out.push_str(&format!(
            "{name:20} {}\n",
            if *val { "true" } else { "false" }
        ));
    });
    out.push_str(&format!("sandbox_mode        {}\n", opts.sandbox_mode));
    opts.for_each_count(|name, value| out.push_str(&format!("{name:20} {value}\n")));
    out.push_str(&format!("clear_on_reload     {}\n", opts.clear_on_reload));
    out.push_str(&format!("session_restore     {}\n", opts.session_restore));
    out.push_str(&format!("theme               {}\n", opts.theme));
    let disabled_str = opts.disabled_builtins.join(", ");
    out.push_str(&format!("disabled_builtins   [{}]\n", disabled_str));
    let binaries_str = opts
        .command_binaries
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    out.push_str(&format!("command_binaries    {{{}}}\n", binaries_str));

    let p = |k: &str, d: &str| -> String {
        match vars.get(k) {
            Some(Val::String(s)) => format!("{s:?}"),
            _ => d.to_string(),
        }
    };
    out.push_str(&format!(
        "prompt              {}\n",
        p("FSH_PROMPT", "(default)")
    ));
    out.push_str(&format!(
        "prompt_right        {}\n",
        p("FSH_PROMPT_RIGHT", "(none)")
    ));
    out.push_str(&format!(
        "keybinding          {}\n",
        p("FSH_KEYBINDING_MODE", "emacs")
    ));
    drop(vars);
    drop(opts);

    let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(out))));
    Ok(())
}

pub fn get_option_value(env: &Env, key: &str) -> Result<Val, ShellError> {
    let bare_key = key.strip_prefix("options.").unwrap_or(key);
    let opts = env.options.read();

    if let Some(b) = opts.get_bool(bare_key) {
        return Ok(Val::Bool(b));
    }
    if let Some(n) = opts.get_count(bare_key) {
        return Ok(Val::Int(n as i64));
    }

    match bare_key {
        "sandbox_mode" => Ok(Val::String(opts.sandbox_mode.clone())),
        "clear_on_reload" => Ok(Val::String(opts.clear_on_reload.clone())),
        "session_restore" => Ok(Val::String(opts.session_restore.clone())),
        "theme" => Ok(Val::String(opts.theme.clone())),
        "disabled_builtins" => Ok(Val::List(
            opts.disabled_builtins
                .iter()
                .map(|s| Val::String(s.clone()))
                .collect(),
        )),
        "command_binaries" => {
            let mut m = fshell_core::FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            for (k, v) in &opts.command_binaries {
                m.insert(ustr::ustr(k), Val::String(v.clone()));
            }
            Ok(Val::Map(m))
        }
        "prompt" | "prompt_right" | "keybinding" => {
            drop(opts);
            let vars = env.vars.read();
            let var_name = match bare_key {
                "prompt" => "FSH_PROMPT",
                "prompt_right" => "FSH_PROMPT_RIGHT",
                "keybinding" => "FSH_KEYBINDING_MODE",
                _ => unreachable!(),
            };
            Ok(vars.get(var_name).cloned().unwrap_or(match bare_key {
                "keybinding" => Val::String("emacs".into()),
                _ => Val::String("(default)".into()),
            }))
        }
        _ => Err(BuiltinError::InvalidArgument {
            cmd: "config".into(),
            arg: format!("unknown key '{key}'"),
            span: None,
        }
        .into()),
    }
}

fn set_show(key: &str, env: &Env, tx: PipeSender) -> Result<(), ShellError> {
    let val = get_option_value(env, key)?;
    let _ = tx.try_send(PipelinePayload::Data(Arc::new(val)));
    Ok(())
}

fn set_apply(key: &str, vals: &[Val], env: &Env) -> Result<(), ShellError> {
    if vals.is_empty() {
        return Err(ShellError::new(
            ErrorCode::MissingArgument,
            "set: missing value",
        ));
    }
    apply_option(env, key, &vals[0])
}

pub fn apply_option(env: &Env, key: &str, val: &Val) -> Result<(), ShellError> {
    let bare_key = key.strip_prefix("options.").unwrap_or(key);
    if ShellOptions::bool_keys().contains(&bare_key) {
        let b = parse_bool(val)?;
        {
            let mut opts = env.options.write();
            opts.set_bool(bare_key, b)
                .map_err(|e| format!("set: {e}"))?;
        }
        if bare_key == "nounset" {
            // `setopt nounset` is native's spelling of `set -u`. The POSIX
            // engine keeps its own state, and a setting the user asks for
            // explicitly applies there too.
            env.posix_nounset
                .store(b, std::sync::atomic::Ordering::Relaxed);
        }
    } else {
        match bare_key {
            "sandbox_mode" => {
                let s = match val {
                    Val::String(s) => s.clone(),
                    _ => return Err("set: sandbox_mode requires a string value".into()),
                };
                if !matches!(s.as_str(), "prompt" | "deny-all" | "monitor" | "off") {
                    return Err(
                        "set: sandbox_mode must be 'prompt', 'deny-all', 'monitor', or 'off'"
                            .into(),
                    );
                }
                let mut opts = env.options.write();
                opts.sandbox_mode = s;
            }
            "clear_on_reload" => {
                let s = match val {
                    Val::String(s) => s.clone(),
                    _ => return Err("set: clear_on_reload requires a string value".into()),
                };
                if !matches!(s.as_str(), "ask" | "always" | "never") {
                    return Err(ShellError::new(
                        ErrorCode::InvalidArgument,
                        "set: clear_on_reload must be 'ask', 'always', or 'never'",
                    ));
                }
                let mut opts = env.options.write();
                opts.clear_on_reload = s;
            }
            "session_restore" => {
                let s = match val {
                    Val::String(s) => s.clone(),
                    _ => return Err("set: session_restore requires a string value".into()),
                };
                if !matches!(s.as_str(), "none" | "auto" | "picker" | "ask") {
                    return Err(
                        "set: session_restore must be 'none', 'auto', 'picker', or 'ask'".into(),
                    );
                }
                let mut opts = env.options.write();
                opts.session_restore = s;
            }
            "theme" => {
                let s = match val {
                    Val::String(s) => s.clone(),
                    _ => return Err("set: theme requires a string value".into()),
                };
                let config_dir =
                    fshell_engine::config_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
                let theme =
                    fshell_core::theme::Theme::load(&s, &config_dir).map_err(|e| e.to_string())?;

                env.set_theme(Arc::new(theme));

                let mut opts = env.options.write();
                opts.theme = s;
            }
            "disabled_builtins" => {
                let mut list = Vec::new();
                match val {
                    Val::List(l) => {
                        for item in l {
                            if let Val::String(s) = item {
                                list.push(s.clone());
                            } else {
                                return Err(
                                    "set: disabled_builtins list items must be strings".into()
                                );
                            }
                        }
                    }
                    Val::String(s) => {
                        for part in s.split(',') {
                            let trimmed = part.trim();
                            if !trimmed.is_empty() {
                                list.push(trimmed.to_string());
                            }
                        }
                    }
                    _ => {
                        return Err(
                            "set: expected a list or comma-separated string for disabled_builtins"
                                .into(),
                        );
                    }
                }
                let mut opts = env.options.write();
                opts.disabled_builtins = list;
                env.invalidate_builtins_cache();
            }
            "command_binaries" => {
                let mut map = std::collections::HashMap::new();
                match val {
                    Val::Map(m) => {
                        for (k, v) in m {
                            if let Val::String(val_str) = v {
                                map.insert(k.to_string(), val_str.clone());
                            } else {
                                return Err(
                                    "set: command_binaries map values must be strings".into()
                                );
                            }
                        }
                    }
                    _ => {
                        return Err(ShellError::new(
                            ErrorCode::InvalidArgument,
                            "set: expected a map for command_binaries",
                        ));
                    }
                }
                let mut opts = env.options.write();
                opts.command_binaries = map;
            }
            count if ShellOptions::count_keys().contains(&count) => {
                let v = parse_int(val)?;
                env.options.write().set_count(count, v).map_err(|e| {
                    ShellError::new(ErrorCode::InvalidArgument, format!("set: {e}"))
                })?;
            }
            "prompt" | "prompt_right" | "keybinding" => {
                let s = match val {
                    Val::String(s) => s.clone(),
                    _ => {
                        return Err(BuiltinError::InvalidArgument {
                            cmd: "set".into(),
                            arg: format!("{bare_key} requires a string value"),
                            span: None,
                        }
                        .into());
                    }
                };
                if bare_key == "keybinding" && !matches!(s.as_str(), "emacs" | "vi") {
                    return Err(ShellError::new(
                        ErrorCode::InvalidArgument,
                        "set: keybinding must be 'emacs' or 'vi'",
                    ));
                }
                let var_name = match bare_key {
                    "prompt" => "FSH_PROMPT",
                    "prompt_right" => "FSH_PROMPT_RIGHT",
                    "keybinding" => "FSH_KEYBINDING_MODE",
                    _ => unreachable!(),
                };
                let mut vars = env.vars.write();
                vars.insert(var_name.into(), Val::String(s));
            }
            _ => {
                return Err(BuiltinError::InvalidArgument {
                    cmd: "set".into(),
                    arg: format!("unknown key '{key}'"),
                    span: None,
                }
                .into());
            }
        }
    }

    env.sync_options_map()
        .map_err(|e| format!("Lock poisoned during option sync: {e}"))?;

    if !env
        .is_loading_init_script
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        persist_settings(env)?;
    }

    Ok(())
}

fn parse_bool(v: &Val) -> Result<bool, ShellError> {
    match v {
        Val::Bool(b) => Ok(*b),
        Val::String(s) => match s.as_str() {
            "true" | "on" | "yes" | "1" => Ok(true),
            "false" | "off" | "no" | "0" => Ok(false),
            _ => Err(ShellError::invalid_argument("set", s, None)
                .with_help("Expected true/false/on/off/yes/no/1/0")),
        },
        _ => Err(ShellError::new(
            ErrorCode::InvalidArgument,
            "set: expected a boolean or string",
        )),
    }
}

fn parse_int(v: &Val) -> Result<i64, ShellError> {
    match v {
        Val::Int(i) => Ok(*i),
        Val::String(s) => s.parse::<i64>().map_err(|_| {
            ShellError::invalid_argument("set", s, None).with_help("Expected an integer value")
        }),
        _ => Err(ShellError::new(
            ErrorCode::InvalidArgument,
            "set: expected an integer or string",
        )),
    }
}

pub(crate) fn persist_settings(env: &Env) -> Result<(), ShellError> {
    let opts = env.options.read();
    let vars = env.vars.read();

    let prompt = match vars.get("FSH_PROMPT") {
        Some(Val::String(s)) => s.clone(),
        _ => String::new(),
    };
    let prompt_right = match vars.get("FSH_PROMPT_RIGHT") {
        Some(Val::String(s)) => s.clone(),
        _ => String::new(),
    };
    let keybinding = match vars.get("FSH_KEYBINDING_MODE") {
        Some(Val::String(s)) => s.clone(),
        _ => String::new(),
    };
    drop(vars);

    let snapshot = fshell_engine::config::SettingsSnapshot {
        autocd: opts.autocd,
        pipefail: opts.pipefail,
        notify: opts.notify,
        json_auto_parse: opts.json_auto_parse,
        did_you_mean: opts.did_you_mean,
        expand_aliases: opts.expand_aliases,
        sandbox_mode: opts.sandbox_mode.clone(),
        counts: {
            let mut counts = Vec::new();
            opts.for_each_count(|name, value| counts.push((name, value)));
            counts
        },
        prompt,
        prompt_right,
        keybinding,
        errexit: opts.errexit,
        nounset: opts.nounset,
        nullglob: opts.nullglob,
        noglob: opts.noglob,
        nocaseglob: opts.nocaseglob,
        noclobber: opts.noclobber,
        noexec: opts.noexec,
        xtrace: opts.xtrace,
        verbose: opts.verbose,
        ignoreeof: opts.ignoreeof,
        autopushd: opts.autopushd,
        histignoredups: opts.histignoredups,
        cdable_vars: opts.cdable_vars,
        quiet_aliases: opts.quiet_aliases,
        clear_on_reload: opts.clear_on_reload.clone(),
        session_restore: opts.session_restore.clone(),
        theme: opts.theme.clone(),
        disabled_builtins: opts.disabled_builtins.clone(),
        command_binaries: opts.command_binaries.clone(),
        confirm_destructive: opts.confirm_destructive,
        sandbox_all: opts.sandbox_all,
    };
    drop(opts);

    let lines = fshell_engine::config::collect_settings_lines(&snapshot);
    fshell_engine::config::update_managed_settings(&lines)
        .map_err(|e| ShellError::io_error(format!("Failed to persist settings: {e}"), None))
}

fn config_list(env: &Env, tx: PipeSender) -> Result<(), ShellError> {
    let vars = env.vars.read();
    let opts = env.options.read();

    let mut out = String::new();
    out.push_str("[options]\n");
    opts.for_each_bool(|name, val| {
        out.push_str(&format!("{name} = {val}\n"));
    });
    out.push_str(&format!("sandbox_mode = {}\n", opts.sandbox_mode));
    opts.for_each_count(|name, value| out.push_str(&format!("{name} = {value}\n")));
    out.push_str(&format!("clear_on_reload = {}\n", opts.clear_on_reload));
    out.push_str(&format!("session_restore = {}\n", opts.session_restore));
    out.push_str(&format!("theme = {}\n", opts.theme));
    let disabled_str = opts.disabled_builtins.join(", ");
    out.push_str(&format!("disabled_builtins = [{}]\n", disabled_str));
    let binaries_str = opts
        .command_binaries
        .iter()
        .map(|(k, v)| format!("{k} = {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    out.push_str(&format!("command_binaries = {{{}}}\n", binaries_str));
    out.push('\n');

    let prompt_str = match vars.get("FSH_PROMPT") {
        Some(Val::String(s)) => s.clone(),
        _ => "(default)".to_string(),
    };
    out.push_str(&format!("prompt = {prompt_str}\n"));

    let prompt_right_str = match vars.get("FSH_PROMPT_RIGHT") {
        Some(Val::String(s)) => s.clone(),
        _ => "(default)".to_string(),
    };
    out.push_str(&format!("prompt_right = {prompt_right_str}\n"));

    let keybinding_str = match vars.get("FSH_KEYBINDING_MODE") {
        Some(Val::String(s)) => s.clone(),
        _ => "emacs".to_string(),
    };
    out.push_str(&format!("keybinding = {keybinding_str}\n"));

    let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(out))));
    Ok(())
}

fn config_get(env: &Env, key: &str, tx: PipeSender) -> Result<(), ShellError> {
    let val = get_option_value(env, key)?;
    let _ = tx.try_send(PipelinePayload::Data(Arc::new(val)));
    Ok(())
}

pub fn config_set(env: &Env, key: &str, val: &Val) -> Result<(), ShellError> {
    apply_option(env, key, val)
}

fn config_reload_sync(env: &Env) -> Result<(), ShellError> {
    fshell_core::debug_log!("config_reload_sync: resetting to defaults");
    {
        let mut opts = env.options.write();
        *opts = ShellOptions::default();
    }
    {
        let mut vars = env.vars.write();
        vars.remove("FSH_PROMPT");
        vars.remove("FSH_PROMPT_RIGHT");
        vars.remove("FSH_KEYBINDING_MODE");
    }
    env.sync_options_map()
        .map_err(|e| format!("Failed to sync options: {e}"))?;

    fshell_core::debug_log!("config_reload_sync: re-sourcing init.fsh");
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(fshell_engine::load_config_script(env))
    })
    .map_err(|e| format!("Failed to reload init.fsh: {e}"))?;

    fshell_core::debug_log!("config_reload_sync: done");

    Ok(())
}

pub fn config_builtin(
    _in_rx: Option<PipeStream>,
    args: Vec<Val>,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    if args.is_empty() {
        return config_list(env, tx);
    }
    let cmd = match &args[0] {
        Val::String(s) => s.as_str(),
        _ => {
            return Err("config: subcommand must be a string (list/get/set/reload)"
                .to_string()
                .into());
        }
    };
    match cmd {
        "tui" => {
            env.run_config_tui()?;
            Ok(())
        }
        "list" => config_list(env, tx),
        "get" => {
            if args.len() < 2 {
                return Err(
                    ShellError::new(ErrorCode::MissingArgument, "config get: missing key")
                        .maybe_with_span(span),
                );
            }
            let key = match &args[1] {
                Val::String(s) => s.as_str(),
                _ => {
                    return Err(ShellError::new(
                        ErrorCode::InvalidArgument,
                        "config get: key must be a string",
                    )
                    .maybe_with_span(span));
                }
            };
            config_get(env, key, tx)
        }
        "set" => {
            if args.len() < 3 {
                return Err(ShellError::new(
                    ErrorCode::MissingArgument,
                    "config set: missing key or value",
                )
                .maybe_with_span(span));
            }
            let key = match &args[1] {
                Val::String(s) => s.as_str(),
                _ => {
                    return Err(ShellError::new(
                        ErrorCode::InvalidArgument,
                        "config set: key must be a string",
                    )
                    .maybe_with_span(span));
                }
            };
            let val = &args[2];
            config_set(env, key, val)
        }
        "reload" => config_reload_sync(env),
        _ => Err(ShellError::invalid_argument("config", cmd, span)
            .with_help("Expected one of: list/get/set/reload")),
    }
}

pub static ALIAS: CommandSpec = CommandSpec {
    name: "alias",
    aliases: &[],
    summary: "Define, show or remove aliases",
    description: "Defines NAME to expand to the words that follow, written `NAME=WORDS`, \
        `NAME = WORDS` or `NAME WORDS`, and saves the definition to `init.fsh`. A \
        lone NAME shows its expansion; without arguments every alias is listed. An \
        alias never replaces a builtin or a function of the same name.",
    signature: Signature {
        flags: &[Flag {
            id: "delete",
            short: Some('d'),
            long: Some("delete"),
            aliases: &[],
            value: FlagValue::Required(Value {
                name: "NAME",
                kind: ValueKind::Text,
            }),
            description: "Remove the alias NAME, here and from init.fsh",
        }],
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
            explanation: "`ll` now runs `ls -la`.",
        },
        Example {
            input: "alias -d ll",
            explanation: "Remove it again.",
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
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    if let Some(name) = args.text("delete") {
        let removed = env.remove_alias(name);
        if removed.is_none() {
            eprintln!("\x1b[1;33mNotice:\x1b[0m alias '{}' was not defined.", name);
        } else if let Err(e) = fshell_engine::config::remove_alias(name) {
            eprintln!("\x1b[1;31mWarning:\x1b[0m could not update init.fsh: {}", e);
        } else {
            println!("alias '{}' removed.", name);
        }
        drop(tx);
        return Ok(());
    }

    let str_args: Vec<String> = args.rest().iter().map(Val::to_text).collect();
    if str_args.is_empty() {
        let all = env.get_all_aliases();
        if all.is_empty() {
            println!("No aliases defined.");
        } else {
            for (name, expansion) in &all {
                let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(format!(
                    "alias {} = {}",
                    name,
                    fshell_engine::config::fshell_quote(expansion)
                )))));
            }
        }
        drop(tx);
        return Ok(());
    }

    // Single argument without `=`: query existing alias (e.g. `alias ll`)
    if str_args.len() == 1 && !str_args[0].contains('=') {
        let name = &str_args[0];
        if let Some(exp) = env.get_alias(name) {
            let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(format!(
                "alias {} = {}",
                name,
                fshell_engine::config::fshell_quote(&exp)
            )))));
            drop(tx);
            return Ok(());
        } else {
            return Err(ShellError::new(
                ErrorCode::NotFound,
                format!("alias: {}: not found", name),
            )
            .with_help(format!("Define with `alias {name}=\"<expansion>\"`"))
            .maybe_with_span(span));
        }
    }

    let definitions = parse_alias_args(&str_args)?;
    for (name, expansion) in definitions {
        register_alias_entry(&name, &expansion, env)?;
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

fn parse_alias_args(str_args: &[String]) -> Result<Vec<(String, String)>, ShellError> {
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

fn register_alias_entry(name: &str, expansion: &str, env: &Env) -> Result<(), ShellError> {
    if name.is_empty() {
        return Err("alias: name cannot be empty".to_string().into());
    }
    if name.contains(|c: char| c.is_whitespace()) {
        return Err("alias: name cannot contain whitespace".to_string().into());
    }

    let is_loading_init = env
        .is_loading_init_script
        .load(std::sync::atomic::Ordering::SeqCst);
    if !is_loading_init {
        let is_quiet = env.options.read().quiet_aliases;

        if !is_quiet && env.get_builtin(name).is_some() {
            eprintln!(
                "  {}  alias '{}' shadows builtin — will be ignored",
                Color::Yellow.paint("[!]"),
                name,
            );
        }

        if !is_quiet && let Some(old_expansion) = env.get_alias(name) {
            eprintln!(
                "  {}  alias '{}' redefined: {}",
                Color::Cyan.paint("[i]"),
                name,
                fshell_engine::config::fshell_quote(&old_expansion),
            );
        }
    }

    env.register_alias(name, expansion);

    if !is_loading_init && let Err(e) = fshell_engine::config::persist_alias(name, expansion) {
        eprintln!(
            "\x1b[1;31mWarning:\x1b[0m could not write to init.fsh: {}",
            e
        );
    }

    Ok(())
}

fn hook_event(val: &Val) -> Option<Val> {
    fshell_engine::normalize_hook_event(&val.to_text()).map(Val::String)
}

pub static HOOK: CommandSpec = CommandSpec {
    name: "hook",
    aliases: &[],
    summary: "Run a function on a shell event",
    description: "Registers FUNCTION to run on EVENT and saves it to `init.fsh`: \
        `precmd` before each prompt, `preexec` before each command line, `chpwd` \
        after the directory changes, `exit` when the shell exits, or a signal such \
        as `INT` or `SIGWINCH`. Without arguments every hook is listed.",
    signature: Signature {
        flags: &[Flag::switch(
            "delete",
            Some('d'),
            Some("delete"),
            "Remove the hook instead, here and from init.fsh",
        )],
        positionals: &[
            Positional {
                name: "EVENT",
                kind: ValueKind::Custom {
                    expected: "precmd, preexec, chpwd, exit or a signal such as INT",
                    convert: hook_event,
                },
                description: "",
                required: false,
            },
            Positional {
                name: "FUNCTION",
                kind: ValueKind::Text,
                description: "",
                required: false,
            },
        ],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "fn stamp() { date }; hook precmd stamp",
        explanation: "Print the date before each prompt.",
    }],
    related: &[],
    contract: Contract::NONE,
};

pub fn hook_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let event = args.operand("EVENT").map(Val::to_text);
    let function = args.operand("FUNCTION").map(Val::to_text);
    let (event, function) = match (event, function) {
        (Some(event), Some(function)) => (event, function),
        (Some(_), None) => {
            return Err(ShellError::new(
                ErrorCode::MissingArgument,
                "hook: missing operand FUNCTION",
            )
            .with_help(format!("usage: {}", HOOK.synopsis()))
            .maybe_with_span(span));
        }
        _ if args.flag("delete") => {
            return Err(ShellError::new(
                ErrorCode::MissingArgument,
                "hook: --delete needs EVENT and FUNCTION",
            )
            .with_help(format!("usage: {}", HOOK.synopsis()))
            .maybe_with_span(span));
        }
        _ => return list_hooks(env, tx),
    };

    if args.flag("delete") {
        fshell_engine::remove_hook(&event, &function, env)?;
        let _ = fshell_engine::config::remove_hook(&event, &function);
        println!("hook {event} {function} removed.");
        drop(tx);
        return Ok(());
    }

    fshell_engine::register_hook(&event, &function, env)?;
    if !env
        .is_loading_init_script
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        let _ = fshell_engine::config::persist_hook(&event, &function);
        println!("hook {event} {function} registered.");
    }
    drop(tx);
    Ok(())
}

fn list_hooks(env: &Env, tx: PipeSender) -> Result<(), ShellError> {
    let mut found = false;
    for event in &fshell_engine::HOOK_EVENTS {
        for h in &fshell_engine::get_hooks(event, env) {
            let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(format!(
                "hook {event} {h}"
            )))));
            found = true;
        }
    }
    if !found {
        println!("No hooks defined.");
    }
    Ok(())
}

const FUNCTION_NAME: Signature = Signature {
    positionals: &[Positional {
        name: "FUNCTION",
        kind: ValueKind::Text,
        description: "",
        required: true,
    }],
    ..Signature::NONE
};

pub static FUNCED: CommandSpec = CommandSpec {
    name: "funced",
    aliases: &[],
    summary: "Edit a function in your editor",
    description: "Writes FUNCTION's source to a temporary file, opens it in `$EDITOR` (or `$VISUAL`, or nano), and defines the function again from what you save.",
    signature: FUNCTION_NAME,
    examples: &[Example {
        input: "funced greet",
        explanation: "Edit greet and reload it.",
    }],
    related: &["funced", "funcsave"],
    contract: Contract::NONE,
};

pub fn funced_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let name = &args
        .operand("FUNCTION")
        .map(Val::to_text)
        .unwrap_or_default();

    // 1. Retrieve function from memory
    let Some(def) = env.fns.read().get(name).cloned() else {
        return Err(ShellError::function_not_found(name, span));
    };

    // 2. Format the function to source code
    let formatted =
        fshell_core::source::function(name, &def.params, def.ret_type.as_deref(), &def.body);

    // 3. Create temp file
    let tmp_dir = std::env::temp_dir();
    let tmp_path = tmp_dir.join(format!("fsh_funced_{}_{}.fsh", name, std::process::id()));
    std::fs::write(&tmp_path, &formatted)
        .map_err(|e| format!("funced: failed to write temp file: {}", e))?;

    // 4. Determine editor to open
    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or_else(|_| "nano".to_string());

    // 5. Spawn editor
    let mut parts = editor.split_whitespace();
    let cmd = parts
        .next()
        .ok_or("funced: invalid EDITOR environment variable")?;
    let mut command = std::process::Command::new(cmd);
    for part in parts {
        command.arg(part);
    }
    command.arg(&tmp_path);

    // Ensure editor inherits stdin/stdout/stderr for interactive TUI support
    command.stdin(std::process::Stdio::inherit());
    command.stdout(std::process::Stdio::inherit());
    command.stderr(std::process::Stdio::inherit());

    // Configure standard process group for UNIX job control
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    struct EditorTerminalGuard {
        raw_mode_was_enabled: bool,
        shell_pgid: i32,
    }

    impl EditorTerminalGuard {
        fn new() -> Self {
            fshell_engine::suspend_session_logging();
            let raw_mode_was_enabled = fshell_terminal::is_raw_mode_enabled();
            if raw_mode_was_enabled {
                let _ = fshell_terminal::disable_raw_mode();
            }
            #[cfg(unix)]
            let shell_pgid = unsafe { libc::getpgrp() };
            #[cfg(not(unix))]
            let shell_pgid = 0;

            Self {
                raw_mode_was_enabled,
                shell_pgid,
            }
        }
    }

    impl Drop for EditorTerminalGuard {
        fn drop(&mut self) {
            #[cfg(unix)]
            unsafe {
                libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                libc::tcsetpgrp(libc::STDIN_FILENO, self.shell_pgid);
                libc::signal(libc::SIGTTOU, libc::SIG_DFL);
            }
            if self.raw_mode_was_enabled {
                let _ = fshell_terminal::enable_raw_mode();
            }
            fshell_engine::resume_session_logging();
        }
    }

    let _guard = EditorTerminalGuard::new();

    let mut child = command
        .spawn()
        .map_err(|e| format!("funced: failed to spawn editor '{}': {}", editor, e))?;

    // Give child's process group ownership of the terminal
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        libc::tcsetpgrp(libc::STDIN_FILENO, child.id() as i32);
        libc::signal(libc::SIGTTOU, libc::SIG_DFL);
    }

    let status = child
        .wait()
        .map_err(|e| format!("funced: editor process error: {}", e))?;

    drop(_guard);

    if !status.success() {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "funced: editor exited with non-zero status: {:?}",
            status.code()
        )
        .into());
    }

    // 6. Read edited content
    let edited = std::fs::read_to_string(&tmp_path)
        .map_err(|e| format!("funced: failed to read edited temp file: {}", e))?;
    let _ = std::fs::remove_file(&tmp_path);

    // 7. Parse the edited content
    let mut parser = fshell_core::Parser::new(&edited);
    let stmts = parser
        .parse_statements()
        .map_err(|e| format!("funced: failed to parse edited function: {:?}", e))?;

    if stmts.is_empty() {
        return Err("funced: edited function is empty".to_string().into());
    }

    let first = stmts[0].unpack();
    let fshell_core::Stmt::FnDef {
        name: parsed_name,
        params: parsed_params,
        ret_type: parsed_ret,
        body: parsed_body,
    } = first
    else {
        return Err("funced: edited content must define exactly one function"
            .to_string()
            .into());
    };

    if parsed_name != name {
        return Err(ShellError::new(
            ErrorCode::InvalidArgument,
            format!("funced: cannot rename function from '{name}' to '{parsed_name}'"),
        )
        .with_help(format!("Keep the function name as '{name}' when editing"))
        .maybe_with_span(span));
    }

    // 8. Update in memory
    {
        let mut fns = env.fns.write();
        fns.insert(
            name.clone(),
            std::sync::Arc::new(fshell_engine::FnDef {
                params: parsed_params.clone(),
                ret_type: parsed_ret.clone(),
                body: parsed_body.clone(),
            }),
        );
    }

    println!("function '{}' updated in memory.", name);
    drop(tx);
    Ok(())
}

pub static FUNCSAVE: CommandSpec = CommandSpec {
    name: "funcsave",
    aliases: &[],
    summary: "Save a function to init.fsh",
    description: "Writes FUNCTION's source to `init.fsh`, replacing an earlier definition, so every new shell has it.",
    signature: FUNCTION_NAME,
    examples: &[Example {
        input: "funcsave greet",
        explanation: "Keep greet across sessions.",
    }],
    related: &["funced", "funcsave"],
    contract: Contract::NONE,
};

pub fn funcsave_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let name = &args
        .operand("FUNCTION")
        .map(Val::to_text)
        .unwrap_or_default();

    // 1. Retrieve function from memory
    let Some(def) = env.fns.read().get(name).cloned() else {
        return Err(ShellError::function_not_found(name, span));
    };

    // 2. Format the function to source code
    let formatted =
        fshell_core::source::function(name, &def.params, def.ret_type.as_deref(), &def.body);

    // 3. Append/insert it into init.fsh
    fshell_engine::config::persist_function(&formatted).map_err(|e| format!("funcsave: {e}"))?;

    println!("function '{}' saved to init.fsh.", name);
    drop(tx);
    Ok(())
}
