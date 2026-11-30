// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Every shell option by name: its value, its default, how it is set, and
//! whether it may be saved for later shells.

use crate::{Env, ShellOptions, SuggestionMode};
use fshell_core::diagnostic::ErrorCode;
use fshell_core::sandbox::{SandboxMode, SandboxModeError};
use fshell_core::{Diagnostic, FxIndexMap, Val};
use fshell_render::RenderFormat;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use ustr::ustr;

/// Options that describe one run of the shell. Saved, they would make every
/// later interactive shell exit at its first failure, trace or skip each
/// command, or echo its input, so they are never saved.
const SESSION_ONLY: &[&str] = &["errexit", "noexec", "xtrace", "verbose"];

/// The options that are neither switches nor counts.
const VALUE_KEYS: &[&str] = &[
    "sandbox_mode",
    "error_format",
    "error_color",
    "suggestion_mode",
    "clear_on_reload",
    "session_restore",
    "theme",
    "disabled_builtins",
    "command_binaries",
    "error_policy",
    "host_rc",
    "prompt",
    "prompt_right",
    "keybinding",
];

/// The variables that hold the options kept outside [`ShellOptions`].
fn variable_of(key: &str) -> Option<&'static str> {
    match key {
        "prompt" => Some("FSH_PROMPT"),
        "prompt_right" => Some("FSH_PROMPT_RIGHT"),
        "keybinding" => Some("FSH_KEYBINDING_MODE"),
        _ => None,
    }
}

fn invalid(message: impl Into<String>) -> Diagnostic {
    Diagnostic::for_code(ErrorCode::InvalidArgument, message)
}

/// A configuration value the shell cannot apply.
fn misconfigured(message: impl Into<String>) -> Diagnostic {
    Diagnostic::for_code(ErrorCode::ConfigurationError, message)
        .with_help("Change the value or remove the entry, then apply it again.")
}

impl ShellOptions {
    /// Every option name, in the order listings show them.
    pub fn keys() -> impl Iterator<Item = &'static str> {
        Self::bool_keys()
            .iter()
            .chain(Self::count_keys())
            .chain(VALUE_KEYS)
            .copied()
    }

    pub fn is_key(key: &str) -> bool {
        Self::keys().any(|known| known == key)
    }

    /// Whether `key` applies only to the shell that set it.
    pub fn is_session_only(key: &str) -> bool {
        SESSION_ONLY.contains(&key)
    }

    /// The value of `key`, reading an option kept in a variable through
    /// `variable`.
    fn value_of(&self, key: &str, variable: impl Fn(&str) -> Option<Val>) -> Option<Val> {
        if let Some(value) = self.get_bool(key) {
            return Some(Val::Bool(value));
        }
        if let Some(value) = self.get_count(key) {
            return Some(Val::Int(value as i64));
        }
        let strings =
            |items: &[String]| Val::List(items.iter().cloned().map(Val::String).collect());
        Some(match key {
            "sandbox_mode" => Val::String(self.sandbox_mode.name().into()),
            "error_format" => Val::String(self.error_format.name().into()),
            "error_color" => Val::String(self.error_color.name().into()),
            "suggestion_mode" => Val::String(
                match self.suggestion_mode {
                    SuggestionMode::Blocking => "blocking",
                    SuggestionMode::Deferred => "deferred",
                }
                .into(),
            ),
            "clear_on_reload" => Val::String(self.clear_on_reload.clone()),
            "session_restore" => Val::String(self.session_restore.clone()),
            "theme" => Val::String(self.theme.clone()),
            "disabled_builtins" => strings(&self.disabled_builtins),
            "host_rc" => strings(&self.host_rc),
            "command_binaries" => {
                let mut names: Vec<&String> = self.command_binaries.keys().collect();
                names.sort();
                let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                for name in names {
                    map.insert(ustr(name), Val::String(self.command_binaries[name].clone()));
                }
                Val::Map(map)
            }
            "error_policy" => self.error_policy.to_val(),
            "prompt" | "prompt_right" => {
                variable(variable_of(key)?).unwrap_or_else(|| Val::String(String::new()))
            }
            "keybinding" => {
                variable(variable_of(key)?).unwrap_or_else(|| Val::String("emacs".into()))
            }
            _ => return None,
        })
    }

    /// The value `key` has in a shell nobody has configured.
    pub fn default_value(key: &str) -> Option<Val> {
        Self::default().value_of(key, |_| None)
    }
}

fn parse_bool(key: &str, value: &Val) -> Result<bool, Diagnostic> {
    match value {
        Val::Bool(b) => Ok(*b),
        Val::String(s) => match s.as_str() {
            "true" | "on" | "yes" | "1" => Ok(true),
            "false" | "off" | "no" | "0" => Ok(false),
            _ => Err(invalid(format!("{key} takes on or off, not '{s}'"))),
        },
        other => Err(invalid(format!(
            "{key} takes on or off, not {}",
            other.type_name()
        ))),
    }
}

fn parse_int(key: &str, value: &Val) -> Result<i64, Diagnostic> {
    match value {
        Val::Int(i) => Ok(*i),
        Val::String(s) => s
            .parse()
            .map_err(|_| invalid(format!("{key} takes an integer, not '{s}'"))),
        other => Err(invalid(format!(
            "{key} takes an integer, not {}",
            other.type_name()
        ))),
    }
}

fn parse_text(key: &str, value: &Val) -> Result<String, Diagnostic> {
    match value {
        Val::String(s) => Ok(s.clone()),
        other => Err(invalid(format!(
            "{key} takes text, not {}",
            other.type_name()
        ))),
    }
}

fn parse_choice(key: &str, value: &Val, choices: &[&str]) -> Result<String, Diagnostic> {
    let text = parse_text(key, value)?;
    if choices.contains(&text.as_str()) {
        Ok(text)
    } else {
        Err(invalid(format!(
            "{key} must be one of {}, not '{text}'",
            choices.join(", ")
        )))
    }
}

/// A list of words, given as a list or as one comma-separated text.
fn parse_words(key: &str, value: &Val) -> Result<Vec<String>, Diagnostic> {
    match value {
        Val::List(items) => items
            .iter()
            .map(|item| match item {
                Val::String(s) => Ok(s.clone()),
                other => Err(invalid(format!(
                    "{key} takes a list of text, not one holding {}",
                    other.type_name()
                ))),
            })
            .collect(),
        Val::String(s) => Ok(s
            .split(',')
            .map(str::trim)
            .filter(|word| !word.is_empty())
            .map(String::from)
            .collect()),
        other => Err(invalid(format!(
            "{key} takes a list, not {}",
            other.type_name()
        ))),
    }
}

impl Env {
    /// The current value of the option `key` (`options.` may prefix it).
    pub fn option_value(&self, key: &str) -> Result<Val, Diagnostic> {
        let key = key.strip_prefix("options.").unwrap_or(key);
        let variable = variable_of(key).and_then(|name| self.vars.read().get(name).cloned());
        self.options
            .read()
            .value_of(key, |_| variable.clone())
            .ok_or_else(|| invalid(format!("unknown option '{key}'")))
    }

    /// Set the option `key` (`options.` may prefix it) to `value` in this
    /// shell, checking the value and applying what it changes.
    pub fn set_option(&self, key: &str, value: &Val) -> Result<(), Diagnostic> {
        let key = key.strip_prefix("options.").unwrap_or(key);
        if ShellOptions::bool_keys().contains(&key) {
            let on = parse_bool(key, value)?;
            self.options.write().set_bool(key, on).map_err(invalid)?;
            if key == "nounset" {
                // `setopt nounset` is native's spelling of `set -u`; the POSIX
                // engine keeps its own state, which an explicit setting reaches.
                self.posix_nounset.store(on, Ordering::Relaxed);
            }
        } else if ShellOptions::count_keys().contains(&key) {
            let count = parse_int(key, value)?;
            self.options
                .write()
                .set_count(key, count)
                .map_err(invalid)?;
        } else {
            match key {
                "sandbox_mode" => {
                    let text = parse_text(key, value)?;
                    match text.parse::<SandboxMode>() {
                        Ok(mode) => self.options.write().sandbox_mode = mode,
                        Err(error @ SandboxModeError::Prompt) => {
                            return Err(misconfigured(format!("{key} {error}")).with_help(
                                "Use read-only-system; a sandboxed command no longer asks \
                                 before it runs.",
                            ));
                        }
                        Err(error) => return Err(invalid(format!("{key} {error}"))),
                    }
                }
                "error_format" => {
                    let name = parse_choice(key, value, RenderFormat::NAMES)?;
                    let format = RenderFormat::from_name(&name)
                        .ok_or_else(|| invalid(format!("unknown error format '{name}'")))?;
                    self.options.write().error_format = format;
                }
                "error_color" => {
                    let choice = match value {
                        Val::Bool(true) => fshell_render::ColorChoice::Auto,
                        Val::Bool(false) => fshell_render::ColorChoice::Never,
                        other => {
                            let name = parse_choice(
                                key,
                                other,
                                &["auto", "always", "never", "true", "false", "on", "off"],
                            )?;
                            fshell_render::ColorChoice::from_name(&name)
                                .ok_or_else(|| invalid(format!("unknown colour choice '{name}'")))?
                        }
                    };
                    self.options.write().error_color = choice;
                }
                "suggestion_mode" => {
                    let name = parse_choice(key, value, &["blocking", "deferred"])?;
                    self.options.write().suggestion_mode = if name == "blocking" {
                        SuggestionMode::Blocking
                    } else {
                        SuggestionMode::Deferred
                    };
                }
                "clear_on_reload" => {
                    self.options.write().clear_on_reload =
                        parse_choice(key, value, &["ask", "always", "never"])?;
                }
                "session_restore" => {
                    self.options.write().session_restore =
                        parse_choice(key, value, &["none", "auto", "picker", "ask"])?;
                }
                "theme" => {
                    let name = parse_text(key, value)?;
                    let dir = crate::resolve_config_dir().unwrap_or_default();
                    let theme = fshell_core::theme::Theme::load(&name, &dir)
                        .map_err(|e| invalid(format!("theme '{name}': {e}")))?;
                    self.set_theme(Arc::new(theme));
                    self.options.write().theme = name;
                }
                "disabled_builtins" => {
                    self.options.write().disabled_builtins = parse_words(key, value)?;
                    self.invalidate_builtins_cache();
                }
                "host_rc" => {
                    let files = parse_words(key, value)?;
                    if let Some(file) = files
                        .iter()
                        .find(|file| !(file.starts_with('/') || file.starts_with("~/")))
                    {
                        return Err(invalid(format!(
                            "host_rc files are absolute or start with ~/, not '{file}'"
                        )));
                    }
                    self.options.write().host_rc = files;
                }
                "error_policy" => {
                    let policy = fshell_core::diagnostic::ErrorPolicy::from_val(value)
                        .map_err(misconfigured)?;
                    self.options.write().error_policy = policy;
                }
                "command_binaries" => {
                    let Val::Map(entries) = value else {
                        return Err(invalid(format!(
                            "command_binaries takes a record, not {}",
                            value.type_name()
                        )));
                    };
                    let mut binaries = std::collections::HashMap::new();
                    for (name, path) in entries {
                        binaries.insert(name.to_string(), parse_text(name, path)?);
                    }
                    self.options.write().command_binaries = binaries;
                }
                "prompt" | "prompt_right" | "keybinding" => {
                    let text = if key == "keybinding" {
                        parse_choice(key, value, &["emacs", "vi"])?
                    } else {
                        parse_text(key, value)?
                    };
                    // An empty option is the default: the variable is unset and
                    // the side draws its segments.
                    if let Some(name) = variable_of(key) {
                        let mut vars = self.vars.write();
                        if text.is_empty() {
                            vars.remove(name);
                        } else {
                            vars.insert(name.into(), Val::String(text));
                        }
                    }
                }
                _ => return Err(invalid(format!("unknown option '{key}'"))),
            }
        }
        Ok(())
    }

    /// Return every option that can be saved to its default, leaving the
    /// session-only ones and what the invocation chose (`-i`, the engine).
    pub fn reset_saveable_options(&self) -> Result<(), Diagnostic> {
        for key in ShellOptions::keys().filter(|key| !ShellOptions::is_session_only(key)) {
            let Some(default) = ShellOptions::default_value(key) else {
                continue;
            };
            if self.option_value(key)? != default {
                self.set_option(key, &default)?;
            }
        }
        Ok(())
    }

    /// Every option and its value, which `$options` reads.
    pub fn options_record(&self) -> Val {
        let variables: Vec<(&str, Val)> = {
            let vars = self.vars.read();
            ["FSH_PROMPT", "FSH_PROMPT_RIGHT", "FSH_KEYBINDING_MODE"]
                .into_iter()
                .filter_map(|name| Some((name, vars.get(name)?.clone())))
                .collect()
        };
        let options = self.options.read();
        let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
        for key in ShellOptions::keys() {
            let value = options.value_of(key, |name| {
                variables
                    .iter()
                    .find(|(variable, _)| *variable == name)
                    .map(|(_, value)| value.clone())
            });
            if let Some(value) = value {
                map.insert(ustr(key), value);
            }
        }
        Val::Map(map)
    }
}
