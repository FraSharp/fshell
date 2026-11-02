// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `doctor`: the shell's own health, one record per check.
//!
//! Every check reads state; none of them repairs or rewrites anything, so
//! running `doctor` can never change what it reports. A failure carries the
//! command that addresses it.

use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::{FxIndexMap, ShellError};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use miette::SourceSpan;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use ustr::ustr;

/// How one check ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Ok,
    Warn,
    Fail,
    Skip,
}

impl Status {
    /// The word a record and a terminal line both use.
    pub fn label(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "fail",
            Status::Skip => "skip",
        }
    }

    fn is_problem(self) -> bool {
        matches!(self, Status::Warn | Status::Fail)
    }
}

/// One check's outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub check: &'static str,
    pub status: Status,
    pub detail: String,
    /// What to run or change when the status is a problem.
    pub hint: String,
}

impl Finding {
    fn ok(check: &'static str, detail: impl Into<String>) -> Self {
        Self {
            check,
            status: Status::Ok,
            detail: detail.into(),
            hint: String::new(),
        }
    }

    fn warn(check: &'static str, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            check,
            status: Status::Warn,
            detail: detail.into(),
            hint: hint.into(),
        }
    }

    fn fail(check: &'static str, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            check,
            status: Status::Fail,
            detail: detail.into(),
            hint: hint.into(),
        }
    }

    fn skip(check: &'static str, detail: impl Into<String>) -> Self {
        Self {
            check,
            status: Status::Skip,
            detail: detail.into(),
            hint: String::new(),
        }
    }
}

/// A parsed `doctor` invocation.
#[derive(Clone, Copy, Debug, Default)]
pub struct DoctorArgs {
    /// Only report checks that are not healthy.
    pub quiet: bool,
    pub help: bool,
}

/// Parse `doctor` arguments.
pub fn parse_doctor_args(args: &[Val], span: Option<SourceSpan>) -> Result<DoctorArgs, ShellError> {
    let mut parsed = DoctorArgs::default();
    for arg in args {
        let word = arg.to_text();
        match word.as_str() {
            "-q" | "--quiet" => parsed.quiet = true,
            "--help" | "-h" => parsed.help = true,
            // A doctor that silently ignores an argument would hide a typo in
            // a script that runs it.
            other => {
                let error = ShellError::new(
                    ErrorCode::InvalidArgument,
                    format!("doctor: unexpected argument '{other}'"),
                )
                .with_help("Run `help doctor` for the options it implements.");
                return Err(match span {
                    Some(span) => error.with_span(span),
                    None => error,
                });
            }
        }
    }
    Ok(parsed)
}

/// The checks, in the order a person reads them.
fn diagnose(env: &Env) -> Vec<Finding> {
    vec![
        binary(),
        config(),
        history(),
        frecency(),
        path(env),
        login_shell(),
        terminal(),
        environment(),
        capabilities(env),
        sandbox(),
    ]
}

fn features() -> String {
    let mut enabled: Vec<&str> = Vec::new();
    for (name, present) in [
        ("sandbox", cfg!(feature = "sandbox")),
        ("vault", cfg!(feature = "vault")),
        ("ai", cfg!(feature = "ai")),
        ("http", cfg!(feature = "http")),
        ("sql", cfg!(feature = "sql")),
        ("chart", cfg!(feature = "chart")),
        ("notify", cfg!(feature = "notify")),
        ("ff", cfg!(feature = "ff")),
        ("replace", cfg!(feature = "replace")),
        ("extract", cfg!(feature = "extract")),
    ] {
        if present {
            enabled.push(name);
        }
    }
    if enabled.is_empty() {
        "no optional features".to_string()
    } else {
        enabled.join(", ")
    }
}

fn binary() -> Finding {
    let version = env!("CARGO_PKG_VERSION");
    let executable = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|error| format!("unknown executable: {error}"));
    Finding::ok(
        "binary",
        format!("fsh {version} at {executable} ({})", features()),
    )
}

fn config() -> Finding {
    let Some(directory) = fshell_engine::config_dir() else {
        return Finding::fail(
            "config",
            "no configuration directory: neither HOME nor FSH_CONFIG_DIR is usable",
            "Set HOME or FSH_CONFIG_DIR",
        );
    };
    if !writable(&directory) {
        return Finding::fail(
            "config",
            format!("{} is not writable", directory.display()),
            "Check ownership and permissions on the configuration directory",
        );
    }
    let init = directory.join("init.fsh");
    if !init.exists() {
        return Finding::ok("config", format!("{} (no init.fsh)", directory.display()));
    }
    let text = match std::fs::read_to_string(&init) {
        Ok(text) => text,
        Err(error) => {
            return Finding::fail(
                "config",
                format!("{} cannot be read: {error}", init.display()),
                "Check the file's permissions",
            );
        }
    };
    if text.trim().is_empty() {
        return Finding::warn(
            "config",
            format!("{} is empty", init.display()),
            "Startup restores it from a backup; check the file if settings are missing",
        );
    }
    if let Err(error) = fshell_core::Parser::new(&text).parse_statements() {
        return Finding::fail(
            "config",
            format!("{} does not parse: {error}", init.display()),
            "Fix the reported line, or run `config edit`",
        );
    }
    Finding::ok(
        "config",
        format!(
            "{} ({} parses, {} bytes)",
            directory.display(),
            init.display(),
            text.len()
        ),
    )
}

fn history() -> Finding {
    let Some(path) = fshell_history::default_path() else {
        return Finding::skip("history", "no configuration directory to keep a ledger in");
    };
    if !path.exists() {
        return Finding::skip("history", format!("{} does not exist yet", path.display()));
    }
    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    if !writable(&path) {
        return Finding::fail(
            "history",
            format!("{} is not writable ({size} bytes)", path.display()),
            "Check the file's permissions: commands cannot be recorded",
        );
    }
    if size > 0 && !is_sqlite(&path) {
        return Finding::fail(
            "history",
            format!("{} is not a readable ledger", path.display()),
            format!(
                "Move it aside to start a new ledger: mv {} {}.bak",
                path.display(),
                path.display()
            ),
        );
    }
    Finding::ok("history", format!("{} ({size} bytes)", path.display()))
}

fn frecency() -> Finding {
    let Some(path) = crate::cmd::frecency::get_frecency_db_path() else {
        return Finding::skip("frecency", "no cache directory to keep visits in");
    };
    if !path.exists() {
        return Finding::skip("frecency", format!("{} does not exist yet", path.display()));
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return Finding::fail(
                "frecency",
                format!("{} cannot be read: {error}", path.display()),
                "Check the file's permissions",
            );
        }
    };
    match serde_json::from_str::<crate::cmd::frecency::FrecencyDb>(&text) {
        Ok(database) => Finding::ok(
            "frecency",
            format!("{} ({} paths)", path.display(), database.paths.len()),
        ),
        Err(error) => Finding::fail(
            "frecency",
            format!("{} is corrupt: {error}", path.display()),
            format!("Delete it to rebuild: rm {}", path.display()),
        ),
    }
}

fn path(env: &Env) -> Finding {
    let Some(found) = which(env, "fsh") else {
        return Finding::warn(
            "path",
            "fsh is not on PATH",
            "Add the directory holding fsh to PATH so scripts and subshells can reuse it",
        );
    };
    match std::env::current_exe() {
        Ok(running) if same_file(&found, &running) => Finding::ok(
            "path",
            format!("fsh resolves to the running binary at {}", found.display()),
        ),
        Ok(running) => Finding::warn(
            "path",
            format!(
                "PATH resolves fsh to {} but this process runs {}",
                found.display(),
                running.display()
            ),
            "Reinstall or reorder PATH so the two agree",
        ),
        Err(error) => Finding::warn(
            "path",
            format!(
                "fsh resolves to {}; the running binary is unknown: {error}",
                found.display()
            ),
            "Check that the executable can be resolved",
        ),
    }
}

fn login_shell() -> Finding {
    let shell = std::env::var("SHELL").unwrap_or_default();
    if shell.is_empty() {
        return Finding::warn(
            "login-shell",
            "SHELL is not set",
            "Set SHELL to the shell you log in with",
        );
    }
    if shell_ends_with(&shell, "fsh") || shell_ends_with(&shell, "fshell") {
        return Finding::ok("login-shell", format!("SHELL is {shell}"));
    }
    Finding::warn(
        "login-shell",
        format!("SHELL is {shell}"),
        "Run `chsh -s $(command -v fsh)` to make fsh the login shell",
    )
}

fn terminal() -> Finding {
    let term = std::env::var("TERM").unwrap_or_default();
    if !fshell_engine::is_stdout_a_tty() {
        return Finding::skip(
            "terminal",
            "output is not a terminal; nothing interactive to check",
        );
    }
    if term.is_empty() {
        return Finding::warn(
            "terminal",
            "TERM is not set",
            "Set TERM to your terminal type, for example `export TERM=xterm-256color`",
        );
    }
    match fshell_terminal::size() {
        Ok((columns, rows)) => Finding::ok("terminal", format!("{term}, {columns}x{rows}")),
        Err(error) => Finding::warn(
            "terminal",
            format!("{term}, size unavailable: {error}"),
            "Check that the terminal reports a window size",
        ),
    }
}

fn environment() -> Finding {
    let home = std::env::var("HOME").unwrap_or_default();
    if home.is_empty() || !Path::new(&home).is_dir() {
        return Finding::fail(
            "environment",
            format!("HOME is {}", describe_var(&home)),
            "Set HOME to your home directory",
        );
    }
    let temporary = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string());
    if !writable(Path::new(&temporary)) {
        return Finding::fail(
            "environment",
            format!("{temporary} is not writable"),
            "Set TMPDIR to a writable directory",
        );
    }
    let locale = std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default();
    if locale.is_empty() || locale == "C" || locale == "POSIX" {
        return Finding::warn(
            "environment",
            format!(
                "HOME is {home}, TMPDIR is {temporary}, locale is {}",
                describe_var(&locale)
            ),
            "Set LANG (for example `export LANG=en_US.UTF-8`) for non-ASCII output",
        );
    }
    Finding::ok(
        "environment",
        format!("HOME is {home}, TMPDIR is {temporary}, locale is {locale}"),
    )
}

fn capabilities(env: &Env) -> Finding {
    // `is_strict_mode` takes the same lock, so ask before holding it.
    let strict = env.is_strict_mode();
    let (held, denied) = {
        let caps = env.caps.caps.read();
        (caps.held.len(), caps.denied.len())
    };
    if strict && held == 0 {
        return Finding::warn(
            "capabilities",
            "strict mode is on and no capability is granted",
            "Grant the paths you work in: `with caps(ReadDir(\"/your/project\")) { ... }`",
        );
    }
    Finding::ok(
        "capabilities",
        format!(
            "{} mode, {held} granted, {denied} denied",
            if strict { "strict" } else { "open" }
        ),
    )
}

fn sandbox() -> Finding {
    if !cfg!(feature = "sandbox") {
        return Finding::skip("sandbox", "not built in; rebuild with `--features sandbox`");
    }
    #[cfg(target_os = "linux")]
    return Finding::ok("sandbox", "Landlock confinement is available");
    #[cfg(target_os = "macos")]
    return Finding::ok("sandbox", "Seatbelt (SBPL) confinement is available");
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Finding::skip("sandbox", "confinement is not implemented on this platform");
}

/// Whether a file starts with the SQLite header.
fn is_sqlite(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 16];
    file.read_exact(&mut header).is_ok() && &header == b"SQLite format 3\0"
}

/// Whether this process may write to a path.
fn writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: path is a null-terminated string and access only reads it.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// Path of an executable on the shell's PATH, resolved the way `which` does.
fn which(env: &Env, name: &str) -> Option<PathBuf> {
    let path = env
        .vars
        .read()
        .get("PATH")
        .map(Val::to_text)
        .or_else(|| std::env::var("PATH").ok())?;
    path.split(':')
        .filter(|directory| !directory.is_empty())
        .map(|directory| env.resolve_path(directory).join(name))
        .find(|candidate| {
            std::fs::metadata(candidate).is_ok_and(|meta| {
                use std::os::unix::fs::PermissionsExt;
                meta.is_file() && meta.permissions().mode() & 0o111 != 0
            })
        })
}

fn same_file(first: &Path, second: &Path) -> bool {
    match (std::fs::canonicalize(first), std::fs::canonicalize(second)) {
        (Ok(first), Ok(second)) => first == second,
        _ => false,
    }
}

fn shell_ends_with(shell: &str, name: &str) -> bool {
    Path::new(shell)
        .file_name()
        .and_then(|file| file.to_str())
        .is_some_and(|file| file == name)
}

fn describe_var(value: &str) -> String {
    if value.is_empty() {
        "not set".to_string()
    } else {
        value.to_string()
    }
}

fn record(finding: &Finding) -> Val {
    let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
    map.insert(ustr("check"), Val::String(finding.check.to_string()));
    map.insert(
        ustr("status"),
        Val::String(finding.status.label().to_string()),
    );
    map.insert(ustr("detail"), Val::String(finding.detail.clone()));
    map.insert(ustr("hint"), Val::String(finding.hint.clone()));
    Val::Map(map)
}

fn render(findings: &[Finding], quiet: bool) -> String {
    let shown: Vec<&Finding> = findings
        .iter()
        .filter(|finding| !quiet || finding.status.is_problem())
        .collect();
    let width = shown
        .iter()
        .map(|finding| finding.check.len())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for finding in &shown {
        let _ = writeln!(
            out,
            "{:<5} {:<width$}  {}",
            finding.status.label(),
            finding.check,
            finding.detail,
            width = width
        );
        if !finding.hint.is_empty() && finding.status.is_problem() {
            // Line up under the detail column: status, space, check, two spaces.
            let indent = " ".repeat(5 + 1 + width + 2);
            let _ = writeln!(out, "{indent}-> {}", finding.hint);
        }
    }
    let count = |status: Status| findings.iter().filter(|f| f.status == status).count();
    let summary = format!(
        "{} checks: {} ok, {} warning{}, {} failure{}",
        findings.len(),
        count(Status::Ok),
        count(Status::Warn),
        plural(count(Status::Warn)),
        count(Status::Fail),
        plural(count(Status::Fail)),
    );
    let _ = writeln!(out, "{summary}");
    out
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// `doctor [--quiet]`
pub async fn doctor_builtin(
    _in_rx: Option<PipeStream>,
    args: Vec<Val>,
    env: Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let parsed = parse_doctor_args(&args, span)?;
    if parsed.help {
        let topic = crate::help::find_topic("doctor")
            .ok_or_else(|| ShellError::new(ErrorCode::General, "doctor: help is unavailable"))?;
        let color = env.options.read().error_color;
        return crate::utils::emit_text(&env, &tx, crate::help::render_full(topic, color)).await;
    }

    let findings = diagnose(&env);
    if crate::utils::writes_directly(&env) {
        crate::utils::write_stdout(&render(&findings, parsed.quiet))?;
    } else {
        for finding in &findings {
            if parsed.quiet && !finding.status.is_problem() {
                continue;
            }
            if tx
                .send(PipelinePayload::Data(Arc::new(record(finding))))
                .await
                .is_err()
            {
                return Ok(());
            }
        }
    }

    // A failing check is the command's answer, not a shell fault: the report
    // has already said what is wrong, so the status is all that is left.
    let failed = findings
        .iter()
        .any(|finding| finding.status == Status::Fail);
    if failed {
        return Err(ShellError::condition_false());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<DoctorArgs, ShellError> {
        let values: Vec<Val> = args.iter().map(|a| Val::String((*a).to_string())).collect();
        parse_doctor_args(&values, None)
    }

    #[test]
    fn quiet_is_the_only_option_and_an_unknown_one_is_rejected() {
        assert!(!parse(&[]).expect("no arguments").quiet);
        assert!(parse(&["-q"]).expect("quiet").quiet);
        assert!(parse(&["--quiet"]).expect("long quiet").quiet);
        assert!(parse(&["--fix"]).is_err(), "doctor never repairs");
    }

    #[test]
    fn a_quiet_rendering_keeps_only_what_needs_attention() {
        let findings = vec![
            Finding::ok("binary", "fsh 1.0"),
            Finding::warn("path", "not on PATH", "Add it"),
            Finding::fail("home", "missing", "Set HOME"),
            Finding::skip("sandbox", "not built in"),
        ];
        let all = render(&findings, false);
        assert!(all.contains("binary"), "{all}");
        let quiet = render(&findings, true);
        assert!(!quiet.contains("binary"), "{quiet}");
        assert!(
            !quiet.contains("sandbox"),
            "a skip is not a problem: {quiet}"
        );
        assert!(quiet.contains("path") && quiet.contains("home"));
        assert!(
            quiet.contains("4 checks: 1 ok, 1 warning, 1 failure"),
            "{quiet}"
        );
    }

    #[test]
    fn a_hint_is_rendered_only_for_a_problem() {
        let findings = vec![Finding {
            check: "config",
            status: Status::Ok,
            detail: "fine".to_string(),
            hint: "should not be printed".to_string(),
        }];
        assert!(!render(&findings, false).contains("should not be printed"));
    }

    #[test]
    fn every_status_has_a_label_and_a_warning_needs_attention_without_failing() {
        assert_eq!(Status::Ok.label(), "ok");
        assert_eq!(Status::Warn.label(), "warn");
        assert_eq!(Status::Fail.label(), "fail");
        assert_eq!(Status::Skip.label(), "skip");
        assert!(!Status::Ok.is_problem(), "healthy checks are hidden by -q");
        assert!(Status::Warn.is_problem(), "a warning is shown by -q");
        assert!(Status::Fail.is_problem(), "a failure is shown by -q");
        assert!(!Status::Skip.is_problem(), "a skip is informational");
    }

    #[test]
    fn the_features_list_is_never_empty() {
        assert!(!features().is_empty());
    }
}
