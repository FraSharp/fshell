// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The shell state a session saves on the way out and resumes on the way in.

use fshell_core::Val;
use fshell_core::diagnostic::Diagnostic;
use fshell_engine::Env;
use fshell_engine::handoff::HandoffState;

pub(crate) fn restore_session_state(env: &Env, state: HandoffState) {
    {
        let mut vars = env.vars.write();
        // `$options` is computed from the options; sessions saved by older
        // shells hold a stale copy of it as a variable.
        for (k, v) in state.vars.into_iter().filter(|(k, _)| k != "options") {
            vars.insert(k, v);
        }
        vars.insert("FSH_SESSION_ID".to_string(), Val::String(state.session_id));
    }
    {
        let mut fns = env.fns.write();
        for (k, v) in state.fns {
            fns.insert(k, v);
        }
    }
    env.caps.caps.write().restore(state.caps);
    {
        let mut pipes = env.reactive.pipelines.write();
        for (k, v) in state.reactive_pipelines {
            pipes.insert(k, v);
        }
    }
    env.set_cwd(std::path::PathBuf::from(&state.cwd));
    {
        let mut opts = env.options.write();
        *opts = state.options;
    }
    {
        let mut hooks = env.hooks.registry.write();
        for (k, v) in state.hooks {
            hooks.insert(k, v);
        }
    }
    env.set_published_exit_code(state.last_exit_code);
    {
        let mut duration = env.prompt.last_duration.write();
        *duration = std::time::Duration::from_secs_f64(state.last_duration_secs);
    }
}

pub(crate) fn save_session_state(env: &Env, session_id: &str) {
    let active_id = {
        let vars = env.vars.read();
        if let Some(Val::String(s)) = vars.get("FSH_SESSION_ID") {
            s.clone()
        } else {
            session_id.to_string()
        }
    };
    if let Some(cfg_dir) = fshell_engine::config_dir() {
        let sessions_dir = cfg_dir.join("sessions");
        if let Err(e) = std::fs::create_dir_all(&sessions_dir) {
            env.render_diagnostic(&Diagnostic::from_io(
                format!("sessions directory {}", sessions_dir.display()),
                &e,
            ));
            return;
        }
        let save_path = sessions_dir.join(format!("{}.json", active_id));

        let state = HandoffState {
            vars: env.vars.read().clone(),
            fns: env.fns.read().clone(),
            caps: env.caps.caps.read().snapshot(),
            reactive_pipelines: {
                let pipes = env.reactive.pipelines.read();
                pipes.clone()
            },
            session_id: session_id.to_string(),
            cwd: env.cwd().to_string_lossy().to_string(),
            options: env.options.read().clone(),
            hooks: env.hooks.registry.read().clone(),
            last_exit_code: *env.prompt.last_exit_code.read(),
            last_duration_secs: env.prompt.last_duration.read().as_secs_f64(),
            last_error: env.get_last_error().as_ref().map(|diag| diag.serialized()),
            undo_step: None,
            undo_command: None,
        };

        if let Ok(content) = serde_json::to_string_pretty(&state) {
            let _ = std::fs::write(&save_path, content);
        }
    }
}
