// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, OptionSyntax, Positional,
    Signature, ValueKind,
};
use fshell_engine::settings;
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload, ShellOptions};
use std::sync::Arc;

mod alias;
pub use alias::*;

pub(super) const SAVE: Flag = Flag::switch(
    "save",
    Some('s'),
    Some("save"),
    "Also save the change in settings.toml for later interactive shells",
);

fn setopt_impl(args: &Arguments, env: &Env, value: bool) -> Result<(), Diagnostic> {
    let names: Vec<String> = args.rest().iter().map(Val::to_text).collect();
    let save = args.flag("save");
    if save {
        if names.is_empty() {
            return Err(Diagnostic::for_code(
                ErrorCode::MissingArgument,
                "--save needs the OPTION to save",
            ));
        }
        check_savable(&names)?;
    }
    for name in &names {
        env.set_option(name, &Val::Bool(value))?;
    }
    if save {
        save_options(env, &names)?;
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
    description: "Turns on each OPTION in this shell, and with `--save` for later \
        interactive shells too. Without one it prints the main options and their \
        values. `set -o` lists every boolean option.",
    notes: "",
    signature: Signature {
        flags: &[SAVE],
        rest: Some(option_names(false)),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "setopt pipefail",
            explanation: "A pipeline fails when any of its stages does.",
        },
        Example {
            input: "setopt --save pipefail",
            explanation: "The same, here and in every later interactive shell.",
        },
    ],
    related: &["unsetopt", "set", "config"],
    contract: Contract::NONE,
};

pub static UNSETOPT: CommandSpec = CommandSpec {
    name: "unsetopt",
    aliases: &[],
    summary: "Turn shell options off",
    description: "Turns off each OPTION in this shell, and with `--save` for later \
        interactive shells too.",
    notes: "",
    signature: Signature {
        flags: &[SAVE],
        rest: Some(option_names(true)),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "unsetopt --save did_you_mean",
        explanation: "Stop suggesting a command for a mistyped one, from now on.",
    }],
    related: &["setopt", "set", "config"],
    contract: Contract::NONE,
};

pub fn setopt_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    if args.rest().is_empty() && !args.flag("save") {
        let opts = env.options.read();
        let on_off = |on: bool| if on { "on" } else { "off" };
        let mut out = String::new();
        for (name, on) in [
            ("autocd     ", opts.autocd),
            ("pipefail   ", opts.pipefail),
            ("notify     ", opts.notify),
            ("json_auto_parse", opts.json_auto_parse),
            ("did_you_mean", opts.did_you_mean),
            ("confirm_destructive", opts.confirm_destructive),
            ("sandbox_all", opts.sandbox_all),
            ("welcome    ", opts.welcome),
        ] {
            out.push_str(&format!("{name} {}\n", on_off(on)));
        }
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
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
    notes: "",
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    env.ensure_env_populated();
    let unset_fns_only = args.text("kind") == Some("function");

    for name in args.rest().iter().map(Val::to_text) {
        if !unset_fns_only && let Some(error) = fshell_engine::reserved_variable(&name) {
            return Err(error);
        }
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

pub static SET: CommandSpec = CommandSpec {
    name: "set",
    aliases: &[],
    summary: "Show or change options, variables and positional parameters",
    description: "Without arguments, lists the variables. `-e`, `-x`, `-u`, `-v`, `-n`, `-C` and `-f` \
        turn on errexit, xtrace, nounset, verbose, noexec, noclobber and nullglob, and the \
        same letters after `+` turn them off; `-o NAME` and `+o NAME` do so by name, and a \
        lone `-o` lists every option. Words after the options, or after `--`, become the \
        positional parameters. Without a leading option, `set KEY` shows a setting and \
        `set KEY VALUE...` changes it.",
    notes: "",
    signature: Signature {
        rest: Some(Positional {
            name: "ARGUMENT",
            kind: ValueKind::Any,
            description: "An option, a parameter, or a setting and its value",
            required: false,
        }),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "set -eu",
            explanation: "Stop at the first failure and on an unset variable.",
        },
        Example {
            input: "set -- a b c",
            explanation: "Make `$1`, `$2` and `$3` a, b and c.",
        },
    ],
    related: &["setopt", "unsetopt", "config"],
    contract: Contract::NONE,
};

pub fn set_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let args = args.rest();
    if args.is_empty() {
        return set_list(env, tx);
    }

    if let Val::String(first) = &args[0]
        && (first.starts_with('-') || first.starts_with('+'))
    {
        return set_flags_or_positional(args, env, tx);
    }

    match args.len() {
        1 => {
            let key = match &args[0] {
                Val::String(s) => s.as_str(),
                _ => {
                    return Err(Diagnostic::for_code(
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
                    return Err(Diagnostic::for_code(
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

fn set_flags_or_positional(args: &[Val], env: &Env, tx: PipeSender) -> Result<(), Diagnostic> {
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
                        return Err(Diagnostic::invalid_argument(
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

fn set_list(env: &Env, tx: PipeSender) -> Result<(), Diagnostic> {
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

fn set_show(key: &str, env: &Env, tx: PipeSender) -> Result<(), Diagnostic> {
    let val = env.option_value(key)?;
    let _ = tx.try_send(PipelinePayload::Data(Arc::new(val)));
    Ok(())
}

fn set_apply(key: &str, vals: &[Val], env: &Env) -> Result<(), Diagnostic> {
    let Some(value) = vals.first() else {
        return Err(Diagnostic::for_code(
            ErrorCode::MissingArgument,
            "set: missing value",
        ));
    };
    env.set_option(key, value)
}

fn bare_key(key: &str) -> &str {
    key.strip_prefix("options.").unwrap_or(key)
}

pub(super) fn settings_error(message: String) -> Diagnostic {
    Diagnostic::io_error(message, None)
}

/// Refuse, before anything changes, an option that does not exist or applies
/// to one session only.
fn check_savable(keys: &[String]) -> Result<(), Diagnostic> {
    for key in keys.iter().map(|key| bare_key(key)) {
        if !ShellOptions::is_key(key) {
            return Err(Diagnostic::for_code(
                ErrorCode::InvalidArgument,
                format!("unknown option '{key}'"),
            ));
        }
        if ShellOptions::is_session_only(key) {
            return Err(Diagnostic::for_code(
                ErrorCode::InvalidArgument,
                format!("{key} applies to this session only and cannot be saved"),
            ));
        }
    }
    Ok(())
}

/// Save the current value of each option in `keys` to `settings.toml`. An
/// option at its default is removed from the file instead, so it follows the
/// default from then on.
pub fn save_options(env: &Env, keys: &[String]) -> Result<(), Diagnostic> {
    check_savable(keys)?;
    let mut entries = Vec::with_capacity(keys.len());
    for key in keys.iter().map(|key| bare_key(key)) {
        let value = env.option_value(key)?;
        let is_default = ShellOptions::default_value(key).as_ref() == Some(&value);
        entries.push((key, value, is_default));
    }
    settings::update(|settings| {
        for (key, value, is_default) in &entries {
            if *is_default {
                settings.remove_option(key);
            } else {
                settings.set_option(key, value)?;
            }
        }
        Ok(())
    })
    .map_err(settings_error)
}

fn forget_options(keys: &[String]) -> Result<(), Diagnostic> {
    for key in keys.iter().map(|key| bare_key(key)) {
        if !ShellOptions::is_key(key) {
            return Err(Diagnostic::for_code(
                ErrorCode::InvalidArgument,
                format!("unknown option '{key}'"),
            ));
        }
    }
    settings::update(|settings| {
        for key in keys {
            settings.remove_option(bare_key(key));
        }
        Ok(())
    })
    .map_err(settings_error)
}

/// Return the saved options to what `settings.toml` says and load the saved
/// configuration and `init.fsh` again; fails when any of it did not load.
pub fn reload_configuration(env: &Env) -> Result<(), Diagnostic> {
    let outcome = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(fshell_engine::startup::reload(env))
    });
    if outcome.clean {
        Ok(())
    } else {
        Err(Diagnostic::io_error(
            "the configuration did not load cleanly",
            None,
        ))
    }
}

/// Every option and its value, in the form `settings.toml` takes.
fn config_list(env: &Env, tx: PipeSender) -> Result<(), Diagnostic> {
    let mut listing = settings::Settings::default();
    for key in ShellOptions::keys() {
        listing
            .set_option(key, &env.option_value(key)?)
            .map_err(settings_error)?;
    }
    let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(
        listing.to_text(),
    ))));
    Ok(())
}

const KEY: Positional = Positional {
    name: "KEY",
    kind: ValueKind::Text,
    description: "An option name, as `config list` shows them",
    required: true,
};

const fn config_subcommand(
    name: &'static str,
    summary: &'static str,
    signature: Signature,
) -> CommandSpec {
    CommandSpec {
        name,
        aliases: &[],
        summary,
        description: "",
        notes: "",
        signature,
        examples: &[],
        related: &[],
        contract: Contract::NONE,
    }
}

pub static CONFIG: CommandSpec = CommandSpec {
    name: "config",
    aliases: &[],
    summary: "Show, change and save shell options",
    description: "Without a subcommand lists every option and its value, in the form \
        `settings.toml` takes. A change applies to this shell only unless it is \
        saved: saved options live in `settings.toml` in the configuration directory \
        and apply to every later interactive shell.",
    notes: "",
    signature: Signature {
        subcommands: &[
            config_subcommand("list", "Every option and its value", Signature::NONE),
            config_subcommand(
                "get",
                "The value of one option",
                Signature {
                    positionals: &[KEY],
                    ..Signature::NONE
                },
            ),
            config_subcommand(
                "set",
                "Set an option in this shell, and with --save in later ones",
                Signature {
                    flags: &[SAVE],
                    positionals: &[
                        KEY,
                        Positional {
                            name: "VALUE",
                            kind: ValueKind::Any,
                            description: "Text, a number, a list or a record, as the option takes",
                            required: true,
                        },
                    ],
                    ..Signature::NONE
                },
            ),
            config_subcommand(
                "save",
                "Save the current value of options for later shells",
                Signature {
                    rest: Some(KEY),
                    ..Signature::NONE
                },
            ),
            config_subcommand(
                "forget",
                "Remove saved options, so later shells use the default",
                Signature {
                    rest: Some(KEY),
                    ..Signature::NONE
                },
            ),
            config_subcommand(
                "reload",
                "Apply settings.toml and init.fsh again",
                Signature::NONE,
            ),
            config_subcommand(
                "tui",
                "Browse and change options interactively",
                Signature::NONE,
            ),
        ],
        subcommand_optional: true,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "config set --save sort_max_items 500000",
            explanation: "Raise the sort limit here and in every later shell.",
        },
        Example {
            input: "config forget sort_max_items",
            explanation: "Later shells use the default limit again.",
        },
    ],
    related: &["setopt", "unsetopt", "set", "reload"],
    contract: Contract::NONE,
};

pub fn config_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let Some(sub) = args.subcommand() else {
        return config_list(env, tx);
    };
    let key = || sub.operand("KEY").map(Val::to_text).unwrap_or_default();
    let keys = || sub.rest().iter().map(Val::to_text).collect::<Vec<_>>();
    match sub.spec().name {
        "list" => config_list(env, tx),
        "get" => set_show(&key(), env, tx),
        "set" => {
            let key = key();
            let value = sub.operand("VALUE").cloned().ok_or_else(|| {
                Diagnostic::for_code(ErrorCode::MissingArgument, "config set: missing VALUE")
            })?;
            let save = sub.flag("save");
            if save {
                check_savable(std::slice::from_ref(&key))?;
            }
            env.set_option(&key, &value)?;
            if save {
                save_options(env, &[key])?;
            }
            Ok(())
        }
        "save" => save_options(env, &keys()),
        "forget" => forget_options(&keys()),
        "reload" => reload_configuration(env),
        "tui" => env.run_config_tui(),
        name => Err(format!("config: `{name}` is declared but not handled").into()),
    }
}

fn hook_event(val: &Val) -> Option<Val> {
    fshell_engine::normalize_hook_event(&val.to_text()).map(Val::String)
}

pub static HOOK: CommandSpec = CommandSpec {
    name: "hook",
    aliases: &[],
    summary: "Run a function on a shell event",
    description: "Registers FUNCTION to run on EVENT in this shell, and with `--save` \
        in later interactive shells too: `precmd` before each prompt, `preexec` \
        before each command line, `chpwd` after the directory changes, `exit` when \
        the shell exits, or a signal such as `INT` or `SIGWINCH`. A saved hook \
        needs its function defined at startup, by `funcsave` or in `init.fsh`. \
        Without arguments every hook is listed.",
    notes: "",
    signature: Signature {
        flags: &[
            Flag::switch(
                "delete",
                Some('d'),
                Some("delete"),
                "Remove the hook instead; with --save, from later shells too",
            ),
            SAVE,
        ],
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
    examples: &[
        Example {
            input: "fn stamp() { date }; hook precmd stamp",
            explanation: "Print the date before each prompt.",
        },
        Example {
            input: "funcsave stamp; hook --save precmd stamp",
            explanation: "Keep doing so in every later interactive shell.",
        },
    ],
    related: &[],
    contract: Contract::NONE,
};

pub fn hook_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let event = args.operand("EVENT").map(Val::to_text);
    let function = args.operand("FUNCTION").map(Val::to_text);
    let (event, function) = match (event, function) {
        (Some(event), Some(function)) => (event, function),
        (Some(_), None) => {
            return Err(Diagnostic::for_code(
                ErrorCode::MissingArgument,
                "hook: missing operand FUNCTION",
            )
            .with_help(format!("usage: {}", HOOK.synopsis()))
            .maybe_with_span(span));
        }
        _ if args.flag("delete") => {
            return Err(Diagnostic::for_code(
                ErrorCode::MissingArgument,
                "hook: --delete needs EVENT and FUNCTION",
            )
            .with_help(format!("usage: {}", HOOK.synopsis()))
            .maybe_with_span(span));
        }
        _ => return list_hooks(env, tx),
    };

    let save = args.flag("save");
    if args.flag("delete") {
        fshell_engine::remove_hook(&event, &function, env)?;
        if save {
            settings::update(|settings| Ok(settings.remove_hook(&event, &function)))
                .map_err(settings_error)?;
        }
        drop(tx);
        return Ok(());
    }

    fshell_engine::register_hook(&event, &function, env)?;
    if save {
        settings::update(|settings| settings.add_hook(&event, &function))
            .map_err(settings_error)?;
    }
    drop(tx);
    Ok(())
}

fn list_hooks(env: &Env, tx: PipeSender) -> Result<(), Diagnostic> {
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
    description: "Writes FUNCTION's source to a temporary file, opens it in `$VISUAL`, then `$EDITOR`, then nano, and defines the function again from what you save.",
    notes: "",
    signature: FUNCTION_NAME,
    examples: &[Example {
        input: "funced greet",
        explanation: "Edit greet and reload it.",
    }],
    related: &["funcsave"],
    contract: Contract::NONE,
};

pub fn funced_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let name = &args
        .operand("FUNCTION")
        .map(Val::to_text)
        .unwrap_or_default();

    // 1. Retrieve function from memory
    let Some(def) = env.fns.read().get(name).cloned() else {
        return Err(Diagnostic::function_not_found(name, span));
    };

    // 2. Format the function to source code
    let formatted =
        fshell_core::source::function(name, &def.params, def.ret_type.as_deref(), &def.body);

    // 3. Create temp file
    let tmp_dir = std::env::temp_dir();
    let tmp_path = tmp_dir.join(format!("fsh_funced_{}_{}.fsh", name, std::process::id()));
    std::fs::write(&tmp_path, &formatted).map_err(|e| {
        fshell_core::diagnostic::Diagnostic::from_io("funced: failed to write temp file", &e)
    })?;

    // 4. Determine editor to open
    let mut command = fshell_engine::editor::command(env, &tmp_path);

    // 5. Spawn editor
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
        _loan: fshell_engine::TerminalLoan,
        shell_pgid: i32,
    }

    impl EditorTerminalGuard {
        fn new(env: &Env) -> Result<Self, Diagnostic> {
            let loan = fshell_engine::lend_terminal_to_child(env)?;
            fshell_engine::suspend_session_logging();
            #[cfg(unix)]
            let shell_pgid = unsafe { libc::getpgrp() };
            #[cfg(not(unix))]
            let shell_pgid = 0;

            Ok(Self {
                _loan: loan,
                shell_pgid,
            })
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
            fshell_engine::resume_session_logging();
        }
    }

    let _guard = EditorTerminalGuard::new(env)?;

    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command.spawn().map_err(|e| {
        fshell_core::diagnostic::Diagnostic::from_io(
            format!("funced: failed to spawn editor '{program}'"),
            &e,
        )
    })?;

    // Give child's process group ownership of the terminal
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        libc::tcsetpgrp(libc::STDIN_FILENO, child.id() as i32);
        libc::signal(libc::SIGTTOU, libc::SIG_DFL);
    }

    let status = child.wait().map_err(|e| {
        fshell_core::diagnostic::Diagnostic::from_io("funced: editor process error", &e)
    })?;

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
    let edited = std::fs::read_to_string(&tmp_path).map_err(|e| {
        fshell_core::diagnostic::Diagnostic::from_io("funced: failed to read edited temp file", &e)
    })?;
    let _ = std::fs::remove_file(&tmp_path);

    // 7. Parse the edited content
    let mut parser = fshell_core::Parser::new(&edited).with_source(std::sync::Arc::new(
        fshell_core::span::SourceFile::eval(edited.as_str()),
    ));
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
        return Err(Diagnostic::for_code(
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
    summary: "Save a function for later shells",
    description: "Writes FUNCTION's definition to `functions/FUNCTION.fsh` in the \
        configuration directory, replacing an earlier one, so every later \
        interactive shell has it. With `--delete` the saved definition is removed \
        instead; the function stays defined in this shell.",
    notes: "",
    signature: Signature {
        flags: &[Flag::switch(
            "delete",
            Some('d'),
            Some("delete"),
            "Remove the saved definition instead",
        )],
        ..FUNCTION_NAME
    },
    examples: &[
        Example {
            input: "funcsave greet",
            explanation: "Keep greet across sessions.",
        },
        Example {
            input: "funcsave --delete greet",
            explanation: "Stop loading it in later shells.",
        },
    ],
    related: &["funced", "hook"],
    contract: Contract::NONE,
};

pub fn funcsave_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let name = args
        .operand("FUNCTION")
        .map(Val::to_text)
        .unwrap_or_default();

    if args.flag("delete") {
        if !settings::forget_function(&name).map_err(settings_error)? {
            return Err(Diagnostic::for_code(
                ErrorCode::NotFound,
                format!("funcsave: no saved function '{name}'"),
            )
            .maybe_with_span(span));
        }
        drop(tx);
        return Ok(());
    }

    let Some(def) = env.fns.read().get(&name).cloned() else {
        return Err(Diagnostic::function_not_found(&name, span));
    };
    let source =
        fshell_core::source::function(&name, &def.params, def.ret_type.as_deref(), &def.body);
    settings::save_function(&name, &source).map_err(settings_error)?;
    drop(tx);
    Ok(())
}
