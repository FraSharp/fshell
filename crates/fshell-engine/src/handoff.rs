// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Val;
use fxhash::FxHashMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Serializable snapshot of shell environment for process handoff.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct HandoffState {
    pub vars: FxHashMap<String, Val>,
    pub fns: crate::FnTable,
    /// The capability policy a successor decides under: grants, deny list,
    /// strict mode and sealed state.
    pub caps: fshell_capabilities::CapsRegistry,
    pub reactive_pipelines: FxHashMap<String, String>,
    pub session_id: String,
    pub cwd: String,
    pub options: crate::ShellOptions,
    pub hooks: FxHashMap<String, Vec<String>>,
    pub last_exit_code: i64,
    pub last_duration_secs: f64,
    /// The diagnostic `$last_error` and `explain` report, with the snippet
    /// windows needed to render it without the original source.
    #[serde(default)]
    pub last_error: Option<fshell_core::diagnostic::SerializedDiagnostic>,
    /// The undo step a child shell's redirections are journaled into.
    #[serde(default)]
    pub undo_step: Option<std::path::PathBuf>,
    /// The command line that opened [`Self::undo_step`], used to label a late
    /// step when the parent has already sealed it.
    #[serde(default)]
    pub undo_command: Option<String>,
}

impl HandoffState {
    /// Snapshot everything a successor process needs to continue as `env`.
    pub fn capture(env: &crate::Env) -> Self {
        // Lock order must follow docs/LOCK-ORDERING.md: caps → vars → fns →
        // jobs → reactive → tracked → options, then prompt/hooks.
        let caps = env.caps.caps.read();
        let vars = env.vars.read();
        let fns = env.fns.read();
        let reactive = env.reactive.pipelines.read();
        let options = env.options.read();
        let hooks = env.hooks.registry.read();
        let duration = env.prompt.last_duration.read();

        HandoffState {
            vars: vars.clone(),
            fns: fns.clone(),
            caps: caps.snapshot(),
            reactive_pipelines: reactive.clone(),
            session_id: match vars.get("FSH_SESSION_ID") {
                Some(Val::String(s)) => s.clone(),
                _ => "unknown".to_string(),
            },
            cwd: env.cwd().to_string_lossy().to_string(),
            options: options.clone(),
            hooks: hooks.clone(),
            last_exit_code: env.exit_code(),
            last_duration_secs: duration.as_secs_f64(),
            last_error: env.get_last_error().as_ref().map(|diag| diag.serialized()),
            undo_step: crate::undo::current_step_or_report(env),
            undo_command: crate::undo::current_command(),
        }
    }
}

/// Write handoff state for `reload --full` and return its path.
///
/// Written atomically but not synced: it only needs to reach the process that
/// replaces this one. Private (0600 in a 0700 directory): it holds variables.
pub fn save_handoff(state: &HandoffState) -> Result<PathBuf, String> {
    let cache_dir = private_dir()?;
    let final_path = cache_dir.join("handoff.json");
    let content =
        serde_json::to_vec(state).map_err(|e| format!("Failed to serialize handoff state: {e}"))?;
    let tmp_path = final_path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp_path);
    write_private(&tmp_path, &content)?;
    std::fs::rename(&tmp_path, &final_path)
        .map_err(|e| format!("Failed to move handoff file into place: {e}"))?;
    Ok(final_path)
}

/// The per-user directory handoff files live in, created private.
pub(crate) fn private_dir() -> Result<PathBuf, String> {
    let dir = crate::cache_dir().ok_or_else(|| "HOME not set".to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create cache dir: {e}"))?;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    Ok(dir)
}

/// Create `path` readable only by its owner and write `content` to it. The
/// path must not exist yet: an existing file is never reused.
pub(crate) fn write_private(path: &Path, content: &[u8]) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("Failed to create handoff file: {e}"))?;
    file.write_all(content)
        .map_err(|e| format!("Failed to write handoff file: {e}"))
}

/// Read and restore handoff state from file.
/// Returns the state on success. On error, the handoff file is cleaned up
/// and the caller should start with a fresh environment.
pub fn load_handoff(path: &std::path::Path) -> Result<HandoffState, String> {
    let content =
        std::fs::read_to_string(path).map_err(|e| format!("Failed to read handoff file: {e}"))?;

    // catch_unwind guards against serde panicking on structural mismatch
    let result = std::panic::catch_unwind(|| {
        serde_json::from_str::<HandoffState>(&content)
            .map_err(|e| format!("Failed to deserialize handoff state: {e}"))
    });

    match result {
        Ok(Ok(state)) => {
            let _ = std::fs::remove_file(path);
            Ok(state)
        }
        Ok(Err(e)) => {
            let backup_path = path.with_extension("json.corrupted");
            let _ = std::fs::rename(path, backup_path);
            Err(e)
        }
        Err(panic) => {
            let backup_path = path.with_extension("json.corrupted");
            let _ = std::fs::rename(path, backup_path);
            let msg = panic
                .downcast_ref::<String>()
                .map(|s| s.as_str())
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("unknown panic during deserialization");
            Err(format!("Handoff deserialization panicked: {msg}"))
        }
    }
}
