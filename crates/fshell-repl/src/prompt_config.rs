// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::prompt_config::PromptConfig;

/// The prompt layout in `prompt.toml`, or the default one. A file that cannot
/// be read or parsed is reported and the default used.
pub fn load_config() -> PromptConfig {
    let Some(path) = fshell_engine::resolve_config_dir().map(|p| p.join("prompt.toml")) else {
        return PromptConfig::default();
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return PromptConfig::default(),
        Err(e) => {
            eprintln!("fsh: {}: {e}", path.display());
            return PromptConfig::default();
        }
    };
    toml_edit::de::from_str(&text).unwrap_or_else(|e| {
        eprintln!("fsh: {}: {e}", path.display());
        PromptConfig::default()
    })
}

pub fn save_config(config: &PromptConfig) -> Result<(), String> {
    let dir = fshell_engine::ensure_config_dir()
        .ok_or_else(|| "cannot find or create config directory".to_string())?;
    let content =
        toml_edit::ser::to_string_pretty(config).map_err(|e| format!("serialization: {}", e))?;
    let path = dir.join("prompt.toml");
    fshell_engine::settings::write_atomically(&path, content.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}
