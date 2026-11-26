// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `prompt.toml`: the prompt layout a session starts with, and the one the
//! customizer saves.

use fshell_core::prompt_config::PromptConfig;
use std::fs;
use std::io;
use std::path::PathBuf;

const FILE_NAME: &str = "prompt.toml";

/// A `prompt.toml` that could not be read or parsed.
#[derive(Debug)]
pub struct LoadError {
    pub path: PathBuf,
    pub message: String,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

/// The layout `prompt.toml` holds, or the default one when there is no file.
pub fn load() -> Result<PromptConfig, LoadError> {
    let Some(path) = crate::resolve_config_dir().map(|dir| dir.join(FILE_NAME)) else {
        return Ok(PromptConfig::default());
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(PromptConfig::default()),
        Err(e) => {
            return Err(LoadError {
                path,
                message: e.to_string(),
            });
        }
    };
    toml_edit::de::from_str(&text).map_err(|e| LoadError {
        path,
        message: e.to_string(),
    })
}

/// Save `config` to `prompt.toml`, replacing the file in one step, and
/// return the path written.
pub fn save(config: &PromptConfig) -> Result<PathBuf, String> {
    let dir = crate::ensure_config_dir()
        .ok_or_else(|| "cannot find or create config directory".to_string())?;
    let content =
        toml_edit::ser::to_string_pretty(config).map_err(|e| format!("serialization: {e}"))?;
    let path = dir.join(FILE_NAME);
    crate::settings::write_atomically(&path, content.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}
