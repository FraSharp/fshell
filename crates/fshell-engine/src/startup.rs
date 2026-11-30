// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What a shell runs before its first command.
//!
//! A shell started with neither `--login` nor an interactive session runs
//! nothing. Otherwise, in order:
//!
//! 1. an interactive shell applies the options saved in `settings.toml`;
//! 2. a login shell sources `/etc/profile`, the first of `~/.bash_profile`,
//!    `~/.bash_login` and `~/.profile`, then `~/.zprofile`;
//! 3. an interactive shell then sources the host rc files the `host_rc` option
//!    names, the functions saved in `functions/`, defines the saved aliases,
//!    sources `init.fsh`, and registers the saved hooks.
//!
//! A file that fails is reported on stderr as a diagnostic naming it, and
//! startup goes on.

use crate::Env;
use crate::settings::{self, Settings};
use fshell_core::diagnostic::{Diagnostic, ErrorCode};
use fshell_core::{Expr, Stmt, StringPart, Val};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// How the shell was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invocation {
    /// `--login`, or a program name starting with `-`.
    pub login: bool,
    /// A person is typing the commands, or `-i` says to behave as if so.
    pub interactive: bool,
}

/// Whether a startup step completed cleanly.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub clean: bool,
}

impl Outcome {
    const CLEAN: Outcome = Outcome { clean: true };

    fn and(self, other: Outcome) -> Outcome {
        Outcome {
            clean: self.clean && other.clean,
        }
    }
}

/// How each part of startup went.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// The login profiles and host rc files.
    pub host_files: Outcome,
    /// The saved configuration and `init.fsh`.
    pub configuration: Outcome,
}

impl Report {
    pub fn clean(&self) -> bool {
        self.host_files.clean && self.configuration.clean
    }
}

/// A configuration entry the shell skipped, as a configuration diagnostic.
fn report_configuration(env: &Env, source: &Path, message: impl std::fmt::Display) -> Outcome {
    env.report_diagnostic(&Diagnostic::for_code(
        ErrorCode::ConfigurationError,
        format!("{}: {message}", source.display()),
    ));
    Outcome { clean: false }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// The profiles a login shell sources, in order, among those that exist.
pub fn login_profiles(home: &Path) -> Vec<PathBuf> {
    let user = [".bash_profile", ".bash_login", ".profile"]
        .into_iter()
        .map(|name| home.join(name))
        .find(|path| path.is_file());
    [
        Some(PathBuf::from("/etc/profile")),
        user,
        Some(home.join(".zprofile")),
    ]
    .into_iter()
    .flatten()
    .filter(|path| path.is_file())
    .collect()
}

/// The host rc files the `host_rc` option names, with `~/` expanded.
fn host_rc_files(env: &Env, home: &Path) -> Vec<PathBuf> {
    env.options
        .read()
        .host_rc
        .iter()
        .map(|file| match file.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(file),
        })
        .collect()
}

/// Source a POSIX shell file with the POSIX engine.
async fn source_host_file(env: &Env, path: &Path) -> Outcome {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) => {
            env.report_diagnostic(&Diagnostic::from_io(path.display(), &error));
            return Outcome { clean: false };
        }
    };
    let Some(handler) = crate::posix_handler() else {
        env.report_diagnostic(&Diagnostic::engine(
            ErrorCode::EngineFailure,
            format!(
                "{}: the POSIX engine is not available to source it",
                path.display()
            ),
        ));
        return Outcome { clean: false };
    };
    let source = std::sync::Arc::new(fshell_core::span::SourceFile::new(
        path.to_string_lossy(),
        content,
    ));
    match handler(source, Vec::new(), env.clone(), false).await {
        Ok(_) => Outcome::CLEAN,
        // The diagnostic's label names the file and line.
        Err(error) => {
            env.report_posix_diagnostic(&error.diagnostic());
            Outcome { clean: false }
        }
    }
}

/// Source a native file, as `source` does.
async fn source_fsh_file(env: &Env, path: &Path) -> Outcome {
    let statement = Stmt::Source {
        path: Expr::String(vec![StringPart::unquoted(
            path.to_string_lossy().into_owned(),
        )]),
        bash: false,
    };
    match crate::eval_stmt(&statement, env, false).await {
        Ok(_) => Outcome::CLEAN,
        // The diagnostic's label already names the file and line.
        Err(error) => {
            env.report_diagnostic(&error);
            Outcome { clean: false }
        }
    }
}

/// The saved settings, once their options are applied.
#[derive(Debug, Default)]
pub struct SavedSettings {
    pub settings: Settings,
    /// Whether every saved option applied.
    pub outcome: Outcome,
}

impl Default for Outcome {
    fn default() -> Self {
        Outcome::CLEAN
    }
}

/// Apply the options saved in `settings.toml`. A problem is reported and its
/// entry skipped.
pub fn apply_saved_options(env: &Env) -> SavedSettings {
    let Some(path) = settings::path() else {
        return SavedSettings::default();
    };
    let settings = match Settings::read(&path) {
        Ok(settings) => settings,
        Err(e) => {
            env.report_diagnostic(&Diagnostic::for_code(ErrorCode::ConfigurationError, e));
            return SavedSettings {
                settings: Settings::default(),
                outcome: Outcome { clean: false },
            };
        }
    };
    let mut outcome = Outcome::CLEAN;
    for problem in settings.problems() {
        outcome = outcome.and(report_configuration(env, &path, problem));
    }
    for (key, value) in settings.applicable_options() {
        if let Err(error) = env.set_option(&key, &value) {
            // The entry's own report says what to do about it.
            let mut problem = Diagnostic::for_code(
                ErrorCode::ConfigurationError,
                format!("{}: options.{key}: {error}", path.display()),
            );
            if let Some(help) = error.help() {
                problem = problem.with_help(help);
            }
            env.report_diagnostic(&problem);
            outcome = outcome.and(Outcome { clean: false });
        }
    }
    SavedSettings { settings, outcome }
}

/// Source the login profiles.
pub async fn source_login_profiles(env: &Env) -> Outcome {
    let Some(home) = home() else {
        return Outcome::CLEAN;
    };
    let mut outcome = Outcome::CLEAN;
    for profile in login_profiles(&home) {
        outcome = outcome.and(source_host_file(env, &profile).await);
    }
    outcome
}

/// Source the host rc files `host_rc` names.
pub async fn source_host_rc(env: &Env) -> Outcome {
    let Some(home) = home() else {
        return Outcome::CLEAN;
    };
    let mut outcome = Outcome::CLEAN;
    for file in host_rc_files(env, &home) {
        outcome = outcome.and(source_host_file(env, &file).await);
    }
    outcome
}

/// Load the saved functions and aliases, `init.fsh`, and the saved hooks.
pub async fn load_saved_configuration(env: &Env, settings: &Settings) -> Outcome {
    env.is_loading_init_script.store(true, Ordering::SeqCst);
    let outcome = load_configuration_files(env, settings).await;
    env.is_loading_init_script.store(false, Ordering::SeqCst);
    outcome
}

async fn load_configuration_files(env: &Env, settings: &Settings) -> Outcome {
    let mut outcome = Outcome::CLEAN;
    let Some(dir) = crate::resolve_config_dir() else {
        return outcome;
    };
    if let Err(e) = crate::load_completions(env) {
        outcome = outcome.and(report_configuration(env, &dir, e));
    }
    let settings_path = dir.join(settings::FILE_NAME);

    match settings::saved_functions() {
        Ok(files) => {
            for file in files {
                outcome = outcome.and(source_fsh_file(env, &file).await);
            }
        }
        Err(e) => {
            outcome = outcome.and(report_configuration(env, &dir.join("functions"), e));
        }
    }

    for (name, expansion) in settings.aliases() {
        if let Ok(expansion) = expansion {
            env.register_alias(&name, &expansion);
        }
    }

    let init = dir.join("init.fsh");
    if init.is_file() {
        let _profile = crate::profiler::ProfilerState::guard(
            &env.profiler,
            "source init.fsh",
            crate::profiler::ProfilerCategory::Source,
        );
        outcome = outcome.and(source_fsh_file(env, &init).await);
    }

    for (event, functions) in settings.hooks() {
        let Ok(functions) = functions else {
            continue;
        };
        for function in functions {
            if let Err(e) = crate::register_hook(&event, &function, env) {
                outcome = outcome.and(report_configuration(
                    env,
                    &settings_path,
                    format!("hooks.{event}: {e}"),
                ));
            } else if !env.fns.read().contains_key(&function) {
                outcome = outcome.and(report_configuration(
                    env,
                    &settings_path,
                    format!("hooks.{event}: function '{function}' is not defined"),
                ));
            }
        }
    }
    outcome
}

/// Run every startup step the invocation calls for.
pub async fn run(env: &Env, invocation: Invocation) -> Report {
    let saved = if invocation.interactive {
        apply_saved_options(env)
    } else {
        SavedSettings::default()
    };
    run_after_options(env, invocation, &saved).await
}

/// Run the startup steps after [`apply_saved_options`], for a caller that
/// needed the saved options earlier.
pub async fn run_after_options(env: &Env, invocation: Invocation, saved: &SavedSettings) -> Report {
    if invocation.interactive {
        crate::login::bump_shlvl(env);
    } else {
        crate::login::ensure_shlvl(env);
    }
    env.vars
        .write()
        .insert("FSH_LOGIN".to_string(), Val::Bool(invocation.login));

    let mut report = Report {
        host_files: Outcome::CLEAN,
        configuration: Outcome::CLEAN,
    };
    if invocation.login {
        report.host_files = source_login_profiles(env).await;
    }
    if invocation.interactive {
        report.host_files = report.host_files.and(source_host_rc(env).await);
        report.configuration = saved
            .outcome
            .and(load_saved_configuration(env, &saved.settings).await);
    }
    report
}

/// Return the saved options to what `settings.toml` says and load the saved
/// configuration and `init.fsh` again. Host files are not sourced again: they
/// typically extend variables such as `PATH` each time they run.
pub async fn reload(env: &Env) -> Outcome {
    if let Err(e) = env.reset_saveable_options() {
        env.report_diagnostic(&e);
    }
    let saved = apply_saved_options(env);
    saved
        .outcome
        .and(load_saved_configuration(env, &saved.settings).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_profiles_take_the_first_bash_profile_then_zprofile() {
        let home = tempfile::tempdir().expect("temporary home");
        for name in [".bash_login", ".profile", ".zprofile"] {
            std::fs::write(home.path().join(name), "").expect("profile written");
        }
        let user: Vec<PathBuf> = login_profiles(home.path())
            .into_iter()
            .filter(|path| path.starts_with(home.path()))
            .collect();
        assert_eq!(
            user,
            [
                home.path().join(".bash_login"),
                home.path().join(".zprofile")
            ]
        );
    }
}
