// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::error::BuiltinError;
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::span::Span;
use fshell_engine::command::{Arguments, CommandSpec, Contract, Signature};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream};

pub static EVAL_DIRENV: CommandSpec = CommandSpec {
    name: "eval_direnv",
    aliases: &[],
    summary: "Load the directory's environment",
    description: "When the working directory has a `.envrc` or `.env`, runs `direnv export json` \
        and applies the variables it sets and unsets. Without direnv, or when it \
        fails, a `.env` is loaded as `load_env_file` does.",
    notes: "",
    signature: Signature::NONE,
    examples: &[],
    related: &["direnv_init", "load_env_file"],
    contract: Contract::NONE,
};

pub fn eval_direnv_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    // Check process spawn capability
    env.enforce_capability("eval_direnv", CapAction::ProcessSpawn)?;

    let current_dir = env.cwd();

    // Check if .envrc or .env exists first to avoid spawning process unnecessarily
    let envrc_exists = current_dir.join(".envrc").exists();
    let dotenv_exists = current_dir.join(".env").exists();
    if !envrc_exists && !dotenv_exists {
        drop(tx);
        return Ok(());
    }

    // Run `direnv export json`
    let output = match std::process::Command::new("direnv")
        .args(["export", "json"])
        .current_dir(&current_dir)
        .output()
    {
        Ok(out) => out,
        Err(_) => {
            // direnv is probably not installed, fallback to direct .env loading if it exists
            if dotenv_exists {
                return load_env_file_internal(env, tx);
            }
            drop(tx);
            return Ok(());
        }
    };

    if !output.status.success() {
        // direnv failed, fallback to direct .env if it exists
        if dotenv_exists {
            return load_env_file_internal(env, tx);
        }
        let err_msg = String::from_utf8_lossy(&output.stderr).to_string();
        drop(tx);
        return Err(BuiltinError::CommandFailed {
            cmd: "direnv".into(),
            status: output.status.code().unwrap_or(1),
            stderr: err_msg.clone(),
        }
        .into());
    }

    let json_str = String::from_utf8_lossy(&output.stdout).to_string();
    if json_str.trim().is_empty() || json_str.trim() == "{}" {
        drop(tx);
        return Ok(());
    }

    // Parse the JSON env map
    let parsed: serde_json::Value = serde_json::from_str(&json_str)
        .map_err(|e| format!("Failed to parse direnv JSON output: {}", e))?;

    if let serde_json::Value::Object(map) = parsed {
        let mut vars = env.vars.write();
        for (key, val) in map {
            match val {
                serde_json::Value::Null => {
                    vars.remove(&key);
                }
                serde_json::Value::String(s) => {
                    vars.insert(key, Val::String(s));
                }
                other => {
                    vars.insert(key, Val::String(other.to_string()));
                }
            }
        }
    }

    drop(tx);
    Ok(())
}

pub static LOAD_ENV_FILE: CommandSpec = CommandSpec {
    name: "load_env_file",
    aliases: &[],
    summary: "Load variables from .env",
    description: "Sets each `KEY=VALUE` line of the working directory's `.env` as a shell \
        variable, under the read capability for the file. Without a `.env` it \
        does nothing.",
    notes: "",
    signature: Signature::NONE,
    examples: &[],
    related: &["eval_direnv"],
    contract: Contract::NONE,
};

pub fn load_env_file_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    load_env_file_internal(env, tx)
}

fn load_env_file_internal(env: &Env, tx: PipeSender) -> Result<(), Diagnostic> {
    let current_dir = env.cwd();
    let dotenv_path = current_dir.join(".env");

    if !dotenv_path.exists() {
        drop(tx);
        return Ok(());
    }

    // Check capability to read the file
    env.enforce_capability("load_env", CapAction::ReadFile(dotenv_path.clone()))?;

    let content = std::fs::read_to_string(&dotenv_path).map_err(|e| {
        fshell_core::diagnostic::Diagnostic::from_io("Failed to read .env file", &e)
    })?;

    let mut vars = env.vars.write();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // strip optional leading "export "
        let mut process_line = trimmed;
        if let Some(after) = trimmed.strip_prefix("export ") {
            process_line = after.trim();
        }

        if let Some((key, val_raw)) = process_line.split_once('=') {
            let key = key.trim();
            let mut val = val_raw.trim();

            // strip optional quotes
            if ((val.starts_with('"') && val.ends_with('"'))
                || (val.starts_with('\'') && val.ends_with('\'')))
                && val.len() >= 2
            {
                val = &val[1..val.len() - 1];
            }

            vars.insert(key.to_string(), Val::String(val.to_string()));
        }
    }

    drop(tx);
    Ok(())
}
