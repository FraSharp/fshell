// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX `type` builtin implementation.
//!
//! Conforms to IEEE Std 1003.1 `type` utility specification.
//! Reports how each argument would be interpreted if used as a command name.

use super::invalid_option;
use fshell_engine::Env;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandResolution {
    Keyword,
    Alias(String),
    SpecialBuiltin,
    Function,
    Builtin,
    Path(String),
    NotFound,
}

/// Names that resolve nowhere are pushed to `diagnostics` for the caller to
/// write to the shell's standard error.
pub fn type_posix(
    args: &[String],
    env: &Env,
    diagnostics: &mut Vec<String>,
) -> Result<(i32, String), String> {
    if args.is_empty() {
        return Ok((0, String::new()));
    }

    let mut short_type = false;
    let mut path_only = false;
    let mut names = Vec::new();
    let mut options = true;
    for argument in args {
        match argument.as_str() {
            "--" if options => options = false,
            "-t" if options => short_type = true,
            "-p" if options => path_only = true,
            "-a" | "-P" if options => {}
            other if options && other.starts_with('-') && other.len() > 1 => {
                return Err(invalid_option("type", other).1);
            }
            _ => {
                names.push(argument.clone());
                options = false;
            }
        }
    }

    let mut exit_code = 0;
    let mut out = String::new();

    for name in names {
        let resolution = resolve_command(&name, env, None);
        if short_type {
            match resolution {
                CommandResolution::Keyword => out.push_str("keyword\n"),
                CommandResolution::Alias(_) => out.push_str("alias\n"),
                CommandResolution::SpecialBuiltin | CommandResolution::Builtin => {
                    out.push_str("builtin\n")
                }
                CommandResolution::Function => out.push_str("function\n"),
                CommandResolution::Path(_) => out.push_str("file\n"),
                CommandResolution::NotFound => exit_code = 1,
            }
            continue;
        }
        if path_only {
            match resolution {
                CommandResolution::Path(path) => out.push_str(&format!("{path}\n")),
                _ => exit_code = 1,
            }
            continue;
        }
        match resolution {
            CommandResolution::Keyword => out.push_str(&format!("{name} is a shell keyword\n")),
            CommandResolution::Alias(alias) => {
                out.push_str(&format!("{name} is an alias for {alias}\n"));
            }
            CommandResolution::SpecialBuiltin => {
                out.push_str(&format!("{name} is a shell builtin\n"));
            }
            CommandResolution::Function => out.push_str(&format!("{name} is a function\n")),
            CommandResolution::Builtin => {
                out.push_str(&format!("{name} is a shell builtin\n"));
            }
            CommandResolution::Path(path) => out.push_str(&format!("{name} is {path}\n")),
            CommandResolution::NotFound => {
                diagnostics.push(format!("type: {name}: not found"));
                exit_code = 1;
            }
        }
    }

    Ok((exit_code, out))
}

pub fn resolve_command(name: &str, env: &Env, path_override: Option<&str>) -> CommandResolution {
    if is_posix_keyword(name) {
        return CommandResolution::Keyword;
    }
    if let Some(alias) = env.get_alias(name) {
        return CommandResolution::Alias(alias);
    }
    if is_special_builtin(name) {
        return CommandResolution::SpecialBuiltin;
    }
    if crate::eval::get_posix_function(env, name).is_some() {
        return CommandResolution::Function;
    }
    if is_posix_builtin(name)
        || (matches!(name, "jobs" | "kill" | "fg" | "bg" | "disown")
            && env.get_builtin(name).is_some())
    {
        return CommandResolution::Builtin;
    }
    // In auto mode the router, not this frontend, owns a command word, so a
    // name this engine has nothing for may still be an fsh command. With
    // `--posix` there is no router: only what this engine can run is reported.
    if env.options.read().interp_mode == fshell_engine::frontend::InterpMode::Auto
        && !env.posix_explicit
    {
        if env.fns.read().contains_key(name) {
            return CommandResolution::Function;
        }
        if fshell_engine::dispatch::is_native_command(name, env) {
            return CommandResolution::Builtin;
        }
    }
    resolve_in_path(name, env, path_override)
        .map(CommandResolution::Path)
        .unwrap_or(CommandResolution::NotFound)
}

fn is_posix_keyword(name: &str) -> bool {
    matches!(
        name,
        "if" | "then"
            | "else"
            | "elif"
            | "fi"
            | "case"
            | "esac"
            | "for"
            | "while"
            | "until"
            | "do"
            | "done"
            | "in"
            | "{"
            | "}"
            | "!"
            | "time"
            | "function"
    )
}

pub fn is_special_builtin(name: &str) -> bool {
    matches!(
        name,
        ":" | "break"
            | "continue"
            | "."
            | "eval"
            | "exec"
            | "exit"
            | "export"
            | "readonly"
            | "return"
            | "set"
            | "shift"
            | "times"
            | "trap"
            | "unset"
    )
}

fn is_posix_builtin(name: &str) -> bool {
    matches!(
        name,
        "true"
            | "false"
            | "local"
            | "read"
            | "printf"
            | "echo"
            | "eval"
            | "test"
            | "["
            | "cd"
            | "pwd"
            | "wait"
            | "umask"
            | "alias"
            | "unalias"
            | "command"
            | "type"
            | "hash"
            | "getopts"
            | "ulimit"
            | "dot"
            | "source"
    )
}

pub fn resolve_in_path(name: &str, env: &Env, path_override: Option<&str>) -> Option<String> {
    if name.contains('/') {
        return executable_absolute_path(env.resolve_path(name));
    }

    let path_var = path_override.map(str::to_string).or_else(|| {
        let vars = env.vars.read();
        vars.get("PATH").map(|value| value.to_text()).or_else(|| {
            vars.get("env").and_then(|value| {
                if let fshell_core::Val::Map(map) = value {
                    map.get(&ustr::ustr("PATH")).map(|path| path.to_text())
                } else {
                    None
                }
            })
        })
    });
    let path_var =
        path_var.unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".to_string());

    for dir in path_var.split(':') {
        let candidate = env.resolve_path(std::path::Path::new(dir).join(name));
        if let Some(path) = executable_absolute_path(candidate) {
            return Some(path);
        }
    }

    None
}

fn executable_absolute_path(path: std::path::PathBuf) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    if unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } != 0 {
        return None;
    }
    Some(path.display().to_string())
}
