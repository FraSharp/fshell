// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The kernel sandbox an external command runs in: the one the environment
//! requests, otherwise the configured policy for the command being launched.

use fshell_core::Diagnostic;
use fshell_core::diagnostic::ErrorCode;
use fshell_engine::Env;

/// The kernel sandbox an external command runs in, if any: the one the
/// environment requests (`sandbox`, `unsafe`), otherwise the configured
/// policy for scripts, shell workers and, with `sandbox_all`, everything.
pub(super) fn confinement_for(
    name: &str,
    resolved: &str,
    env: &Env,
) -> Result<Option<fshell_sandbox::Confinement>, Diagnostic> {
    use fshell_sandbox::{ConfinementError, SandboxProfile};

    let profile = match &env.confinement {
        Some(profile) => (**profile).clone(),
        None => {
            let options = env.options.read();
            let shell_worker = matches!(name, "bash" | "zsh")
                || resolved.ends_with("/bash")
                || resolved.ends_with("/zsh");
            if !(options.sandbox_all || shell_worker || resolved.ends_with(".sh")) {
                return Ok(None);
            }
            SandboxProfile::new(options.sandbox_mode)
        }
    };
    let cwd = env.cwd();
    match fshell_sandbox::Confinement::prepare(&profile, &cwd) {
        Ok(confinement) => Ok(confinement),
        // The configured policy degrades where the kernel has no sandbox, and
        // says so once; an explicit `sandbox` request never runs unconfined.
        Err(ConfinementError::Unavailable(reason)) if env.confinement.is_none() => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                let warning = format!("{reason}; sandboxed commands run unconfined");
                env.render_diagnostic(&Diagnostic::warning(ErrorCode::SandboxError, warning));
            });
            Ok(None)
        }
        Err(error) => Err(Diagnostic::for_code(
            ErrorCode::SandboxError,
            format!("{name}: {error}"),
        )
        .with_help("Check the sandbox profile, or choose a mode this kernel supports.")),
    }
}

/// Put `cmd`, the external command `name` resolved to `resolved`, in the
/// kernel sandbox it runs in, if any. Every engine launches through this, so
/// which commands are confined does not depend on the engine running them.
pub fn confine_external(
    name: &str,
    resolved: &str,
    env: &Env,
    cmd: &mut std::process::Command,
) -> Result<(), Diagnostic> {
    if let Some(confinement) = confinement_for(name, resolved, env)? {
        confinement.install(cmd);
    }
    Ok(())
}
