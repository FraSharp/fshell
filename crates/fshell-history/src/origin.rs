// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Val;
use fshell_engine::Env;
use std::sync::OnceLock;

/// Who ran a command, and from where: the identity columns of the ledger.
#[derive(Debug, Clone)]
pub struct Origin {
    pub cwd: String,
    pub session_id: String,
    pub hostname: String,
    pub username: String,
}

impl Origin {
    /// The origin of a command running in `env`.
    pub fn from_env(env: &Env) -> Self {
        Self {
            cwd: env.cwd().to_string_lossy().into_owned(),
            session_id: session_id(env),
            hostname: crate::hostname(),
            username: crate::username(),
        }
    }

    /// Attribute the command to `session_id`, for a caller that knows its
    /// session better than the environment does — the interactive prompt.
    pub fn in_session(mut self, session_id: &str) -> Self {
        if !session_id.is_empty() {
            self.session_id = session_id.to_string();
        }
        self
    }
}

static PROCESS_SESSION: OnceLock<String> = OnceLock::new();

/// The session that ran a command.
///
/// An interactive shell names its session in `FSH_SESSION_ID`. A one-shot
/// invocation has no such variable, so the process is its own session: two
/// commands an agent runs minutes apart are not runs of the same script.
fn session_id(env: &Env) -> String {
    if let Some(Val::String(session)) = env.vars.read().get("FSH_SESSION_ID")
        && !session.is_empty()
    {
        return session.clone();
    }
    PROCESS_SESSION
        .get_or_init(|| format!("{}-{:x}", std::process::id(), crate::now_ms()))
        .clone()
}
