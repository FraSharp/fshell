// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::lock::Mutex;
use fshell_engine::Env;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

/// The latest finished answer, tagged with the query generation it answers.
type Answer = Arc<Mutex<Option<(usize, Result<String, String>)>>>;

/// Where the current natural-language query stands.
pub enum AgentPhase {
    Idle,
    Loading(tokio::task::JoinHandle<()>),
    Ready(String),
    Failed(String),
}

pub struct AgentModeState {
    pub active: bool,
    pub prompt: String,
    phase: AgentPhase,
    result: Answer,
    generation: Arc<AtomicUsize>,
}

impl Default for AgentModeState {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentModeState {
    pub fn new() -> Self {
        Self {
            active: false,
            prompt: String::new(),
            phase: AgentPhase::Idle,
            result: Arc::new(Mutex::new(None)),
            generation: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn phase(&self) -> &AgentPhase {
        &self.phase
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.phase, AgentPhase::Loading(_))
    }

    /// Abandon the current query: a late answer can no longer publish.
    fn cancel(&mut self) -> usize {
        if let AgentPhase::Loading(handle) = std::mem::replace(&mut self.phase, AgentPhase::Idle) {
            handle.abort();
        }
        self.result.lock().take();
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn reset(&mut self) {
        self.cancel();
        self.active = false;
        self.prompt.clear();
    }

    /// Move a finished query to `Ready` or `Failed`. Returns whether the
    /// phase changed.
    pub fn poll(&mut self) -> bool {
        if !self.is_loading() {
            return false;
        }
        let current = self.generation.load(Ordering::Acquire);
        let Some(result) = self
            .result
            .lock()
            .take()
            .and_then(|(generation, result)| (generation == current).then_some(result))
        else {
            return false;
        };
        self.phase = match result {
            Ok(command) => AgentPhase::Ready(command),
            Err(error) => AgentPhase::Failed(error),
        };
        true
    }

    pub fn trigger_query(&mut self, user_prompt: &str, env: &Env) {
        let qid = self.cancel();
        self.active = true;
        self.prompt = user_prompt.to_string();

        let prompt_clone = user_prompt.to_string();
        let env_clone = env.clone();
        let result_slot = self.result.clone();
        let generation = self.generation.clone();

        let handle = tokio::spawn(async move {
            let result = query_ai_backend(&prompt_clone, &env_clone).await;
            // A cancelled spawn_blocking request may still finish later.
            let mut slot = result_slot.lock();
            if generation.load(Ordering::Acquire) == qid {
                *slot = Some((qid, result));
            }
        });
        self.phase = AgentPhase::Loading(handle);
    }
}

impl Drop for AgentModeState {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(feature = "ai")]
async fn query_ai_backend(prompt: &str, env: &Env) -> Result<String, String> {
    // Use tokio's spawn_blocking for synchronous AiProvider::generate network calls
    let prompt_owned = prompt.to_string();
    let env_owned = env.clone();
    tokio::task::spawn_blocking(move || {
        let provider = fshell_builtins::ai::resolve_provider_with_overrides(None, None);
        if !fshell_builtins::ai_provider::is_provider_configured(&*provider) {
            return Err(format!(
                "AI provider '{}' is not configured. Set ANTHROPIC_API_KEY, NVIDIA_API_KEY, or FSH_AI_API_KEY.",
                provider.name()
            ));
        }

        let system_prompt = fshell_builtins::ai::load_system_prompt();
        let context = fshell_builtins::ai::collect_context(&env_owned);
        let full_prompt = format!(
            "Natural language command request: {}\n\nContext:\n{}",
            prompt_owned, context
        );

        match provider.generate(&system_prompt, &full_prompt) {
            Ok(response) => {
                let cmd = fshell_builtins::ai::extract_fsh_command(&response);
                Ok(cmd.trim().to_string())
            }
            Err(e) => Err(format!("AI generation error: {}", e)),
        }
    })
    .await
    .map_err(|e| format!("Join error: {}", e))?
}

#[cfg(not(feature = "ai"))]
async fn query_ai_backend(_prompt: &str, _env: &Env) -> Result<String, String> {
    Err(
        "AI features are disabled in this build. Rebuild fshell with '--features ai' to enable."
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loading(state: &mut AgentModeState) -> usize {
        let generation = state.cancel();
        state.phase = AgentPhase::Loading(tokio::spawn(std::future::pending()));
        generation
    }

    #[tokio::test]
    async fn an_answer_moves_the_query_to_ready_or_failed() {
        let mut state = AgentModeState::new();
        let generation = loading(&mut state);
        assert!(!state.poll());
        *state.result.lock() = Some((generation, Ok("ls".to_string())));
        assert!(state.poll());
        assert!(matches!(state.phase(), AgentPhase::Ready(command) if command == "ls"));

        let generation = loading(&mut state);
        *state.result.lock() = Some((generation, Err("offline".to_string())));
        assert!(state.poll());
        assert!(matches!(state.phase(), AgentPhase::Failed(error) if error == "offline"));
    }

    #[tokio::test]
    async fn an_answer_to_an_abandoned_query_is_ignored() {
        let mut state = AgentModeState::new();
        let stale = loading(&mut state);
        loading(&mut state);
        *state.result.lock() = Some((stale, Ok("rm -rf /".to_string())));
        assert!(!state.poll());
        assert!(state.is_loading());
    }
}
