// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::diagnostic::{Diagnostic, ErrorCode};
use fshell_core::lock::{Mutex, RwLock};
use std::collections::VecDeque;
use std::sync::Arc;

use crate::{CapAction, CapPromptRequest, lock_caps, lock_ordered};
use fshell_capabilities::CapsRegistry;

/// The grants `caps.json` holds, or why the file could not be read.
pub type PersistedGrants = Result<std::collections::HashSet<fshell_core::ResourceHandle>, String>;

/// Capability registry, audit log, and prompt channel.
pub struct Caps {
    pub caps: Arc<RwLock<CapsRegistry>>,
    pub strict_mode_temp_count: Arc<std::sync::atomic::AtomicU32>,
    pub audit_log: Arc<Mutex<VecDeque<String>>>,
    pub cap_prompt_tx: Arc<tokio::sync::mpsc::Sender<CapPromptRequest>>,
    pub cap_prompt_rx: Arc<Mutex<Option<tokio::sync::mpsc::Receiver<CapPromptRequest>>>>,
    /// What `caps.json` held, once an invocation has read it: `None` until the
    /// first reader, `Some` for every later one. The read and its report happen
    /// together, so a file is read and reported at most once per invocation.
    pub persisted: Arc<Mutex<Option<PersistedGrants>>>,
}

impl Clone for Caps {
    fn clone(&self) -> Self {
        Self {
            caps: self.caps.clone(),
            strict_mode_temp_count: self.strict_mode_temp_count.clone(),
            audit_log: self.audit_log.clone(),
            cap_prompt_tx: self.cap_prompt_tx.clone(),
            cap_prompt_rx: self.cap_prompt_rx.clone(),
            persisted: self.persisted.clone(),
        }
    }
}

impl std::fmt::Debug for Caps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Caps")
            .field("caps", &self.caps)
            .field("strict_mode_temp_count", &self.strict_mode_temp_count)
            .field("audit_log", &self.audit_log)
            .finish()
    }
}

impl crate::Env {
    /// The capability a tag names (see [`fshell_core::capability_tag`]): a
    /// relative path is resolved against the working directory and `~`
    /// against the shell's `HOME`.
    pub fn capability_from_tag(&self, tag: &str) -> Option<fshell_core::ResourceHandle> {
        let home = self
            .vars
            .read()
            .get("HOME")
            .map(|home| std::path::PathBuf::from(home.to_text()));
        fshell_core::ResourceHandle::parse_tag(tag, &self.cwd(), home.as_deref())
    }

    /// Persist capabilities atomically with restricted permissions.
    /// Hold `action` for this session and persist exactly that grant. The
    /// file is written after the registry lock is released.
    ///
    /// Returns whether the grant reached the file: the capability is held
    /// either way, but only a saved one outlives the session.
    pub(crate) fn grant_always(&self, action: &CapAction, cmd_name: &str) -> bool {
        let handle = action.to_resource_handle();
        {
            let mut caps = lock_caps!(self.caps.caps.write());
            if !crate::is_action_allowed(action, cmd_name, &caps) {
                caps.grant(handle.clone());
            }
        }
        match fshell_capabilities::persisted::add(&handle) {
            Ok(()) => true,
            Err(error) => {
                self.report_diagnostic(
                    &Diagnostic::for_code(
                        ErrorCode::ConfigurationError,
                        format!("could not save the grant: {error}"),
                    )
                    .with_help("The grant applies to this session only."),
                );
                false
            }
        }
    }

    /// Enforce strictly, as `--strict` does: hold exactly what the user granted
    /// "always".
    pub fn enter_strict_mode(&self) {
        let grants = self.persisted_grants();
        lock_caps!(self.caps.caps.write()).enter_strict_mode(grants);
    }

    /// The grants `caps.json` holds, reading the file only the first time this
    /// invocation asks.
    ///
    /// A file that cannot be read is reported here, once, and yields nothing to
    /// hold: a later caller reuses that outcome rather than asking and telling
    /// again.
    fn persisted_grants(&self) -> std::collections::HashSet<fshell_core::ResourceHandle> {
        let mut persisted = self.caps.persisted.lock();
        // Only the caller that reads the file reports it: the others reuse the
        // outcome and stay silent.
        let reading = persisted.is_none();
        let outcome = persisted.get_or_insert_with(fshell_capabilities::persisted::load);
        let (grants, problem) = match outcome {
            Ok(grants) => (grants.clone(), None),
            Err(problem) => (
                std::collections::HashSet::new(),
                reading.then(|| problem.clone()),
            ),
        };
        drop(persisted);
        if let Some(problem) = problem {
            self.report_diagnostic(&crate::config::problem(problem));
        }
        grants
    }
}
