// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![allow(clippy::result_large_err)]
use crate::cmdnotfound::{lookup_cached, spawn_background_search};
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::{
    Env, PipeSender, PipeStream, PipelinePayload, StdioTarget, resolve_cached_command_path_at,
};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::io::FromRawFd;
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::AsyncWriteExt;
#[cfg(test)]
use ustr::ustr;

mod cmdnotfound;
mod stderr;
mod structured;

struct CursorStateGuard {
    invalidate_on_drop: bool,
}

impl CursorStateGuard {
    fn new(invalidate_on_drop: bool) -> Self {
        Self { invalidate_on_drop }
    }
}

impl Drop for CursorStateGuard {
    fn drop(&mut self) {
        if self.invalidate_on_drop {
            fshell_tty::mark_cursor_state_unknown();
        }
    }
}

/// Duplicate an already-open descriptor for a child's stdio.
///
/// The duplicate shares the open file description, which is exactly what a
/// shell redirection means: two descriptors writing to one file offset.
fn duplicate_descriptor(descriptor: i32) -> std::io::Result<Stdio> {
    // Close-on-exec matters: pipeline stages spawn concurrently, and a plain
    // `dup` would let a sibling child inherit this descriptor and hold a pipe
    // open after the owner exits.
    // SAFETY: `fcntl` only duplicates a live descriptor owned by this process.
    let duplicated = unsafe { libc::fcntl(descriptor, libc::F_DUPFD_CLOEXEC, 0) };
    if duplicated < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the successful call returned a new descriptor owned here.
    Ok(unsafe { Stdio::from_raw_fd(duplicated) })
}

/// Duplicate a file the planner already opened and capability-checked.
async fn duplicate_plan_file(
    file: &Arc<tokio::sync::Mutex<tokio::fs::File>>,
) -> std::io::Result<Stdio> {
    let file = file.lock().await;
    duplicate_descriptor(file.as_raw_fd())
}

/// Leave a child descriptor closed across `exec`.
///
/// `Stdio::null()` would silently discard writes; a shell's `>&-` closes the
/// descriptor, so a later write fails exactly as it does in a shell.
fn close_child_descriptor(command: &mut std::process::Command, descriptor: i32) {
    // SAFETY: the closure runs in the forked child before `exec` and only calls
    // async-signal-safe `close(2)`.
    unsafe {
        command.pre_exec(move || {
            libc::close(descriptor);
            Ok(())
        });
    }
}

/// Forward a raw byte reader into a pipeline without framing it as records.
///
/// Used for stdout and for any descriptor duplicated onto stdout. Framing here
/// would add newlines and destroy byte-for-byte output.
async fn forward_raw_bytes(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    tx: PipeSender,
    env: Env,
    pid: i32,
    output_cancelled: Arc<AtomicBool>,
) {
    use tokio::io::AsyncReadExt;

    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = match reader.read(&mut buffer).await {
            Ok(0) => break,
            Ok(count) => count,
            Err(_) => {
                if !output_cancelled.swap(true, Ordering::AcqRel) {
                    terminate_process_group(pid);
                }
                break;
            }
        };
        let chunk = bytes::Bytes::copy_from_slice(&buffer[..count]);
        if fshell_engine::send_with_backpressure(&env, &tx, PipelinePayload::Bytes(chunk))
            .await
            .is_err()
        {
            if !output_cancelled.swap(true, Ordering::AcqRel) {
                terminate_process_group(pid);
            }
            break;
        }
    }
}

fn terminate_process_group(pid: i32) {
    if pid > 0 {
        // The child is placed in a process group whose id is its pid. Sending
        // SIGTERM to the group prevents a producer that is no longer being
        // drained from blocking forever on a full stdout pipe.
        unsafe {
            let _ = libc::kill(-pid, libc::SIGTERM);
        }
    }
}

/// The kernel sandbox an external command runs in, if any: the one the
/// environment requests (`sandbox`, `unsafe`), otherwise the configured
/// policy for scripts, shell workers and, with `sandbox_all`, everything.
fn confinement_for(
    name: &str,
    resolved: &str,
    env: &Env,
) -> Result<Option<fshell_sandbox::Confinement>, Diagnostic> {
    use fshell_sandbox::{ConfinementError, SandboxMode, SandboxProfile};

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
            let mode = match options.sandbox_mode.as_str() {
                "deny-all" | "read-only-system" => SandboxMode::ReadOnlySystem,
                "isolated" => SandboxMode::Isolated,
                "prompt" => SandboxMode::Prompt,
                "monitor" => SandboxMode::Monitor,
                _ => return Ok(None),
            };
            SandboxProfile::new(mode)
        }
    };
    let cwd = env.cwd();
    let profile = fshell_sandbox::confirm(&profile, name, &cwd).map_err(|message| {
        Diagnostic::for_code(ErrorCode::SandboxError, format!("{name}: {message}"))
            .with_help("Allow the command to run sandboxed, or change the sandbox policy.")
    })?;
    match fshell_sandbox::Confinement::prepare(&profile, &cwd) {
        Ok(confinement) => Ok(confinement),
        // The configured policy degrades where the kernel has no sandbox, and
        // says so once; an explicit `sandbox` request never runs unconfined.
        Err(ConfinementError::Unavailable(reason)) if env.confinement.is_none() => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                eprintln!("fsh: {reason}; sandboxed commands run unconfined");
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

fn spawn_external_command(
    cmd: &mut std::process::Command,
    pipeline_job: Option<&fshell_engine::job_control::PipelineJobContext>,
    has_controlling_terminal: bool,
) -> std::io::Result<(std::process::Child, i32)> {
    // Keep leader selection, spawn, and terminal handoff in one synchronous
    // critical section. No non-Send lock guard escapes into the async future.
    let mut launch = pipeline_job.map(|job| job.launch.lock());
    let is_pipeline_leader = launch.as_ref().is_some_and(|state| state.is_none());
    let should_transfer = has_controlling_terminal && (launch.is_none() || is_pipeline_leader);
    let pgid = launch.as_ref().and_then(|state| **state).unwrap_or(0);
    fshell_engine::job_control::configure_child_launch(cmd, pgid, should_transfer);

    let child_result = {
        let _launch = fshell_engine::job_control::launch_guard();
        cmd.spawn()
    };
    let child = child_result?;
    let pid = child.id() as i32;
    if let Some(job) = pipeline_job {
        job.pids.lock().push(pid);
    }
    let job_pgid = if let Some(state) = launch.as_mut() {
        if state.is_none() {
            **state = Some(pid);
            pid
        } else {
            state.unwrap_or(pid)
        }
    } else {
        pid
    };
    // Parent-side `setpgid` closes the fork/exec race: the child sets its own
    // group in `pre_exec` (via `process_group`), but it may not have been
    // scheduled yet when a follower tries to join the leader's group or when
    // the parent hands the terminal to the job. Doing it here guarantees the
    // group exists before `tcsetpgrp` and before any follower's `setpgid`.
    // Failures are benign (the child already set it, or already exec'd).
    // SAFETY: `setpgid` on our own direct child with a valid pgid.
    unsafe {
        libc::setpgid(pid, job_pgid);
    }
    if should_transfer {
        // SAFETY: SIGTTOU is ignored during the parent-side handoff.
        unsafe {
            libc::signal(libc::SIGTTOU, libc::SIG_IGN);
            libc::tcsetpgrp(libc::STDIN_FILENO, job_pgid);
            libc::signal(libc::SIGTTOU, libc::SIG_DFL);
        }
    }
    Ok((child, job_pgid))
}

/// Coerces a stream of Val into raw byte stream for legacy standard input.
pub fn coerce_val_to_bytes(val: &Val) -> Vec<u8> {
    let mut buf = Vec::new();
    write_val_to_bytes(val, &mut buf);
    buf
}

fn write_val_to_bytes(val: &Val, buf: &mut Vec<u8>) {
    match val {
        Val::String(s) => buf.extend_from_slice(s.as_bytes()),
        Val::Int(i) => {
            let _ = writeln!(buf, "{}", i);
        }
        Val::Float(f) => {
            let _ = writeln!(buf, "{}", f);
        }
        Val::List(list) => {
            for item in list {
                write_val_to_bytes(item, buf);
                if buf.last() != Some(&b'\n') {
                    buf.push(b'\n');
                }
            }
        }
        other => {
            buf.extend_from_slice(fshell_engine::external_text(other).as_bytes());
        }
    }
}

/// Coerces a Val into raw bytes optimized for the destination external command.
pub fn coerce_val_to_bytes_for_cmd(val: &Val, cmd: &str) -> Vec<u8> {
    if let Val::Blob(bytes) = val {
        return bytes.clone();
    }
    let _ = cmd;
    let text = fshell_engine::external_text(val);
    let mut bytes = text.into_bytes();
    // One record is one line, and an empty record is a blank line: dropping
    // its newline merges it with the next record, so a here-document paragraph
    // break disappears on the way to a deferred command's stdin.
    if bytes.last() != Some(&b'\n') {
        bytes.push(b'\n');
    }
    bytes
}

/// Convert a Val to a string for use as an external command argument or env var.
/// Primitive types (String, Int, Float, Bool, Null) produce their natural string form.
/// Complex types (Map, List, Blob, etc.) use val.to_text() or a type-tagged fallback.
fn val_to_cmd_string(v: &Val) -> String {
    match v {
        Val::String(s) => s.clone(),
        Val::Int(i) => i.to_string(),
        Val::Float(f) => f.to_string(),
        Val::Bool(b) => b.to_string(),
        Val::Null => "null".to_string(),
        Val::Map(_) | Val::List(_) => v.to_text(),
        Val::DateTime(dt) => dt.to_rfc3339(),
        Val::Blob(bytes) => format!("<Blob: {} bytes>", bytes.len()),
        other => format!("<{}>", other.type_name()),
    }
}

struct InteractiveTerminalGuard {
    is_interactive: bool,
    raw_mode_was_enabled: bool,
}

impl InteractiveTerminalGuard {
    fn new(is_interactive: bool) -> Self {
        let is_interactive = is_interactive && !fshell_engine::is_test_mode();
        let mut raw_mode_was_enabled = false;
        let debug_fg = std::env::var("FSH_DEBUG_FG").is_ok();
        if is_interactive {
            raw_mode_was_enabled = fshell_tty::is_raw_mode_enabled();
            if debug_fg {
                eprintln!(
                    "[FSH_DEBUG_FG] guard: raw_mode_was_enabled={}",
                    raw_mode_was_enabled
                );
            }
            if raw_mode_was_enabled {
                if debug_fg {
                    eprintln!("[FSH_DEBUG_FG] guard: disabling raw mode");
                }
                let _ = fshell_tty::disable_raw_mode();
            }
            if debug_fg {
                eprintln!("[FSH_DEBUG_FG] guard: suspending session logging");
            }
            fshell_engine::suspend_session_logging();
        }
        Self {
            is_interactive,
            raw_mode_was_enabled,
        }
    }
}

impl Drop for InteractiveTerminalGuard {
    fn drop(&mut self) {
        if self.is_interactive {
            let debug_fg = std::env::var("FSH_DEBUG_FG").is_ok();
            #[cfg(unix)]
            unsafe {
                if debug_fg {
                    eprintln!(
                        "[FSH_DEBUG_FG] guard: restoring terminal to shell pgid={}",
                        libc::getpgrp()
                    );
                }
                libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                let res = libc::tcsetpgrp(libc::STDIN_FILENO, libc::getpgrp());
                libc::signal(libc::SIGTTOU, libc::SIG_DFL);
                if debug_fg {
                    eprintln!("[FSH_DEBUG_FG] guard: tcsetpgrp returned res={}", res);
                }
            }
            if self.raw_mode_was_enabled {
                if debug_fg {
                    eprintln!("[FSH_DEBUG_FG] guard: re-enabling raw mode");
                }
                let _ = fshell_tty::enable_raw_mode();
            }
            if debug_fg {
                eprintln!("[FSH_DEBUG_FG] guard: resuming session logging");
            }
            fshell_engine::resume_session_logging();
        }
    }
}

/// Checks if a command matches catastrophic destructive patterns (e.g. `rm -rf /` or raw disk writes).
pub fn check_destructive_command(
    name: &str,
    args: &[Val],
    env: &Env,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    // Under an approved manifest the guard cannot be switched off.
    let confirm_destructive = env.options.read().confirm_destructive || env.caps.caps.read().sealed;

    if !confirm_destructive {
        return Ok(());
    }

    let base_name = std::path::Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(name);

    let arg_strs: Vec<String> = args.iter().map(val_to_cmd_string).collect();

    let mut is_destructive = false;
    let mut warning_detail = String::new();

    // 1. Recursive RM targeting root, system dirs, or home root
    if base_name == "rm" {
        let has_recursive = arg_strs.iter().any(|a| {
            a == "-r"
                || a == "-R"
                || a == "--recursive"
                || (a.starts_with('-') && a.contains('r'))
                || (a.starts_with('-') && a.contains('R'))
        });

        if has_recursive {
            let home_dir = std::env::var("HOME").ok().unwrap_or_default();
            for arg in &arg_strs {
                if arg.starts_with('-') {
                    continue;
                }
                let clean = arg.trim_end_matches('/');
                if clean.is_empty()
                    || clean == "/"
                    || clean == "/*"
                    || clean == "/etc"
                    || clean == "/usr"
                    || clean == "/bin"
                    || clean == "/sbin"
                    || clean == "/System"
                    || clean == "/private"
                    || clean == "/var"
                    || clean == "/home"
                    || clean == "/root"
                    || clean == "/Users"
                    || clean == "~"
                    || (!home_dir.is_empty() && clean == home_dir)
                {
                    is_destructive = true;
                    warning_detail = format!("recursive deletion of root/system path '{arg}'");
                    break;
                }
            }
        }
    }

    // 2. Direct dd targeting raw block devices
    if base_name == "dd" {
        for arg in &arg_strs {
            if let Some(target) = arg.strip_prefix("of=")
                && (target.starts_with("/dev/sd")
                    || target.starts_with("/dev/hd")
                    || target.starts_with("/dev/nvme")
                    || target.starts_with("/dev/disk")
                    || target.starts_with("/dev/rdisk"))
            {
                is_destructive = true;
                warning_detail = format!("raw block device write to '{target}'");
                break;
            }
        }
    }

    // 3. Raw disk partitioning / formatting commands
    if matches!(
        base_name,
        "mkfs" | "fdisk" | "parted" | "gdisk" | "cfdisk" | "sfdisk"
    ) || base_name.starts_with("mkfs.")
    {
        is_destructive = true;
        warning_detail = format!("disk formatting or partition manipulation via '{base_name}'");
    }

    // 4. Catastrophic root permission wipe: chmod/chown -R 000 / or 777 /
    if (base_name == "chmod" || base_name == "chown")
        && arg_strs.iter().any(|a| a == "-R" || a == "-r")
    {
        for arg in &arg_strs {
            if arg == "/" || arg == "/*" || arg == "/etc" || arg == "/System" {
                is_destructive = true;
                warning_detail = format!("recursive permission change on '{arg}'");
                break;
            }
        }
    }

    if !is_destructive {
        return Ok(());
    }

    let is_interactive =
        !fshell_engine::is_test_mode() && unsafe { libc::isatty(libc::STDIN_FILENO) == 1 };
    if is_interactive {
        use std::io::Write;
        eprintln!(
            "\n\x1b[1;31m[!] DANGEROUS OPERATION DETECTED:\x1b[0m {name} {}",
            arg_strs.join(" ")
        );
        eprintln!("    Warning: {warning_detail}");
        eprint!("    Type '\x1b[1;32myes\x1b[0m' to proceed, or press Enter to cancel: ");
        let _ = std::io::stderr().flush();

        let mut input = String::new();
        if std::io::stdin().read_line(&mut input).is_ok() && input.trim() == "yes" {
            Ok(())
        } else {
            Err(Diagnostic::for_code(
                fshell_core::diagnostic::ErrorCode::Cancelled,
                format!(
                    "Cancelled dangerous operation: {name} {}",
                    arg_strs.join(" ")
                ),
            )
            .maybe_with_span(span))
        }
    } else {
        Err(Diagnostic::for_code(
            fshell_core::diagnostic::ErrorCode::PermissionDenied,
            format!(
                "Dangerous operation '{name} {}' ({warning_detail}) blocked by default safety guard. Confirm it at a terminal, or turn the guard off with `unsetopt confirm_destructive`.",
                arg_strs.join(" ")
            ),
        )
        .maybe_with_span(span))
    }
}

/// Spawns external shell commands executing legacy binaries securely.
/// Policy checks every external command must pass before it may launch.
///
/// Both the native bridge and the POSIX engine call this, so a command cannot
/// avoid the destructive guard or process/network capabilities by arriving
/// through a different shell grammar.
pub fn preflight_external(
    name: &str,
    args: &[Val],
    env: &Env,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    check_destructive_command(name, args, env, span)?;
    env.enforce_capability(name, fshell_engine::CapAction::ProcessSpawn)
        .map_err(Diagnostic::from)?;

    let is_net_cmd = matches!(
        name,
        "curl"
            | "wget"
            | "ping"
            | "ssh"
            | "dig"
            | "host"
            | "nslookup"
            | "nc"
            | "telnet"
            | "ftp"
            | "sftp"
            | "scp"
            | "rsync"
    );
    let is_git_remote = name == "git"
        && args.iter().any(|arg| {
            if let Val::String(text) = arg {
                matches!(
                    text.as_str(),
                    "clone" | "fetch" | "pull" | "push" | "remote"
                )
            } else {
                false
            }
        });
    let mut checked_net = false;
    for arg in args {
        if let Val::String(text) = arg
            && let Some(host) = extract_host_from_arg(text)
        {
            env.enforce_capability(name, fshell_engine::CapAction::Network(host))
                .map_err(Diagnostic::from)?;
            checked_net = true;
        }
    }
    if (is_net_cmd || is_git_remote) && !checked_net {
        env.enforce_capability(name, fshell_engine::CapAction::Network("any".to_string()))
            .map_err(Diagnostic::from)?;
    }
    Ok(())
}

/// The program a command word names: a configured override, the PATH lookup
/// for a bare name, or the word itself when it contains a slash.
fn resolved_program(name: &str, env: &Env) -> String {
    if let Some(custom_bin) = env.options.read().command_binaries.get(name).cloned() {
        return custom_bin;
    }
    if name.contains('/') {
        return name.to_string();
    }
    let env_path = Some(env.vars.read()).and_then(|vars| {
        // PATH is stored as a top-level variable by populate_env_from_host
        vars.get("PATH").and_then(|pv| {
            if let Val::String(s) = pv {
                if s.is_empty() { None } else { Some(s.clone()) }
            } else {
                None
            }
        })
    });
    let resolved = resolve_cached_command_path_at(name, env_path.as_deref(), &env.cwd())
        .unwrap_or_else(|| name.to_string());
    // A cached path can outlive the file it named; look again before trusting it.
    if resolved.contains('/') && !std::path::Path::new(&resolved).exists() {
        fshell_engine::invalidate_path_cache();
        resolve_cached_command_path_at(name, env_path.as_deref(), &env.cwd())
            .unwrap_or_else(|| name.to_string())
    } else {
        resolved
    }
}

/// Replace this shell process with an external command.
///
/// Builds the same command `run_external` would spawn — capabilities, working
/// directory, exported environment, argument text, the descriptor table and any
/// confinement — and then execs it, so the new image keeps the shell's pid and
/// terminal. Returns only when the command cannot run.
pub fn exec_external(
    name: &str,
    args: Vec<Val>,
    env: &Env,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    preflight_external(name, &args, env, span.clone())?;
    let resolved = resolved_program(name, env);
    let mut cmd = std::process::Command::new(&resolved);
    let cwd = env.cwd();
    if cwd.is_dir() {
        cmd.current_dir(&cwd);
    }
    env.ensure_env_populated();
    {
        let vars = env.vars.read();
        if let Some(Val::Map(map)) = vars.get("env") {
            cmd.env_clear();
            for (key, inherited) in map {
                // The map's key set is the export attribute; a shell assignment
                // to an exported name updates the variable, not the map entry.
                let value = vars.get(key.as_str()).unwrap_or(inherited);
                if matches!(value, Val::Null) {
                    continue;
                }
                cmd.env(key.as_str(), val_to_cmd_string(value));
            }
        }
    }
    let arg_strs: Vec<String> = args.iter().map(val_to_cmd_string).collect();
    cmd.args(&arg_strs);
    // The new image inherits the shell's descriptor table: redirections that
    // apply to the `exec` command are already bound there.
    let failure = |error: std::io::Error| {
        Diagnostic::for_code(ErrorCode::CommandFailed, format!("exec: {name}: {error}"))
            .maybe_with_span(span.clone())
    };
    fshell_engine::descriptors::ChildDescriptors::prepare(&env.descriptors.read())
        .map_err(failure)?
        .attach(&mut cmd)
        .map_err(failure)?;
    confine_external(name, &resolved, env, &mut cmd)?;
    use std::os::unix::process::CommandExt;
    let error = cmd.exec();
    Err(match error.raw_os_error() {
        Some(libc::ENOENT) => {
            let mut not_found = Diagnostic::for_code(
                ErrorCode::CommandNotFound,
                format!("Command not found: {name}"),
            )
            .with_help(
                "Check the command name, PATH variable, or type `help` for available builtins.",
            )
            .maybe_with_span(span.clone());
            if let Some(suggestion) = lookup_cached(name) {
                not_found = not_found.with_suggestion(suggestion);
            }
            not_found
        }
        Some(libc::EACCES) => Diagnostic::for_code(
            ErrorCode::PermissionDenied,
            format!("{name}: permission denied"),
        )
        .maybe_with_span(span.clone()),
        _ => failure(error),
    })
}

pub async fn run_external(
    name: &str,
    mut args: Vec<Val>,
    mut in_rx: Option<PipeStream>,
    env: &Env,
    tx: PipeSender,
    has_next: bool,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let cnf_debug = std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1");
    let ext_start = std::time::Instant::now();
    if cnf_debug {
        eprintln!(
            "[cnf_debug] {}:{}: run_external name={:?} entering",
            file!(),
            line!(),
            name
        );
    }

    // Pre-flight authorization is separated from lookup and launch so traces
    // show whether command policy checks contribute meaningful startup cost.
    let mut capability_span = env.trace.span(
        env.trace_context,
        "external.process_capability_check",
        env.trace_mode,
        serde_json::Map::new(),
    );
    let preflight = preflight_external(name, &args, env, span.clone());
    if let Some(trace_span) = capability_span.take() {
        trace_span.finish(if preflight.is_ok() {
            fshell_engine::trace::SpanOutcome::Ok
        } else {
            fshell_engine::trace::SpanOutcome::Error
        });
    }
    preflight?;

    fshell_core::debug_log!("run_external: name={:?} args={:?}", name, args);

    // 2. Resolve command path using PATH cache (avoids per-execution stat syscalls)
    //    This must happen before sandbox check so sandboxed scripts can be found via custom PATH
    let mut resolve_span = env.trace.span(
        env.trace_context,
        "external.resolve",
        env.trace_mode,
        serde_json::Map::new(),
    );
    let resolved_name = resolved_program(name, env);
    if let Some(trace_span) = resolve_span.take() {
        trace_span.finish(fshell_engine::trace::SpanOutcome::Ok);
    }

    fshell_core::debug_log!("run_external resolved: resolved_name={:?}", resolved_name);
    if cnf_debug {
        eprintln!(
            "[cnf_debug] {}:{}: resolved_name={:?} args={:?}",
            file!(),
            line!(),
            resolved_name,
            args
        );
    }

    let confinement = confinement_for(name, &resolved_name, env)?;

    // 2a. Build command
    let mut cmd = std::process::Command::new(&resolved_name);

    // Detect a controlling terminal independently from the command's stdio routing.
    // A pipeline stage may have piped stdin/stdout while still needing /dev/tty
    // (for example sudo's password prompt). Such a stage still needs foreground
    // terminal ownership.
    // SAFETY: isatty only queries fd state, no side effects.
    let is_piped = in_rx.is_some() || has_next;
    let has_controlling_terminal = !fshell_engine::is_test_mode()
        && unsafe {
            !env.is_captured
                && libc::isatty(libc::STDIN_FILENO) == 1
                && fshell_engine::is_stdout_a_tty()
        };
    let is_interactive = has_controlling_terminal && !is_piped;
    let pipeline_job = env.pipeline_job.clone();

    // Set working directory to the environment's logical cwd. The recorded cwd
    // may no longer exist (removed since it was captured, or the directory the
    // shell was started in was deleted); passing a missing directory to
    // `current_dir` makes spawn fail with ENOENT even though the program exists,
    // so fall back to inheriting the process cwd in that case.
    let recorded_cwd = env.cwd();
    if recorded_cwd.is_dir() {
        cmd.current_dir(&recorded_cwd);
    }

    // Inherit environment variables from fshell state "env" variable.
    // Skip entirely when no env modifications have been made — the child
    // inherits the correct environment from the parent via fork().
    if env.is_env_modified.load(Ordering::Acquire) {
        env.ensure_env_populated();
        // Snapshot the environment map and release the `vars` lock before any
        // capability check. The documented lock order is caps -> vars, so
        // holding `vars` while acquiring `caps` (via enforce_capability) can
        // deadlock against a concurrent caps -> vars path.
        let env_vars: Option<Vec<(ustr::Ustr, String)>> = {
            let vars = env.vars.read();
            match vars.get("env") {
                Some(Val::Map(map)) => Some(
                    map.iter()
                        .filter_map(|(k, inherited)| {
                            // The map's key set is the export attribute; the
                            // value is the shell variable's, since an assignment
                            // to an exported variable updates only that.
                            let value = vars.get(k.as_str()).unwrap_or(inherited);
                            // `Val::Null` marks a name exported with no value:
                            // it is not in a child's environment yet.
                            if matches!(value, Val::Null) {
                                return None;
                            }
                            Some((*k, val_to_cmd_string(value)))
                        })
                        .collect(),
                ),
                _ => None,
            }
        };
        if let Some(env_vars) = env_vars {
            cmd.env_clear();
            // Running a program hands it the exported environment; the spawn
            // grant covers that, as the script could pass any value it reads
            // in the arguments anyway.
            for (k, value) in &env_vars {
                cmd.env(k.as_str(), value);
            }
        }
    }

    // Pre-execution flag injection for structured output (piped/captured non-interactive mode only)
    if !is_interactive && let Some(flag) = structured::maybe_inject_flag(name, &args) {
        args.insert(1, Val::String(flag.to_string()));
    }

    // Pass string formatted arguments (glob/brace expansion already done in pipeline.rs)
    let arg_strs: Vec<String> = args.iter().map(val_to_cmd_string).collect();
    for arg_str in &arg_strs {
        cmd.arg(arg_str);
    }

    let mut merged_reader = None;
    let mut merged_writer = None;
    let mut stderr_is_data = false;

    if in_rx.is_some() {
        cmd.stdin(Stdio::piped());
    } else if is_interactive {
        cmd.stdin(Stdio::inherit());
    }

    if let Some(plan) = env.stdio_plan.clone() {
        let wire_error = |error: std::io::Error| {
            Diagnostic::for_code(
                ErrorCode::CommandFailed,
                format!("failed to wire child stdio: {error}"),
            )
        };

        if plan.stderr_merges_into_stdout() {
            match plan.stdout {
                StdioTarget::Pipeline => {
                    let (reader, writer) = tokio::net::UnixStream::pair().map_err(wire_error)?;
                    let descriptor = writer.as_raw_fd();
                    cmd.stdout(duplicate_descriptor(descriptor).map_err(wire_error)?);
                    cmd.stderr(duplicate_descriptor(descriptor).map_err(wire_error)?);
                    merged_reader = Some(reader);
                    merged_writer = Some(writer);
                }
                StdioTarget::Diagnostic => {
                    cmd.stdout(duplicate_descriptor(libc::STDERR_FILENO).map_err(wire_error)?);
                    cmd.stderr(duplicate_descriptor(libc::STDERR_FILENO).map_err(wire_error)?);
                }
                StdioTarget::File(file) => {
                    cmd.stdout(duplicate_plan_file(&file).await.map_err(wire_error)?);
                    cmd.stderr(duplicate_plan_file(&file).await.map_err(wire_error)?);
                }
                StdioTarget::Closed => {
                    close_child_descriptor(&mut cmd, libc::STDOUT_FILENO);
                    close_child_descriptor(&mut cmd, libc::STDERR_FILENO);
                }
            }
        } else {
            match plan.stdout {
                StdioTarget::Pipeline => {
                    cmd.stdout(Stdio::piped());
                }
                StdioTarget::Diagnostic => {
                    cmd.stdout(duplicate_descriptor(libc::STDERR_FILENO).map_err(wire_error)?);
                }
                StdioTarget::File(file) => {
                    cmd.stdout(duplicate_plan_file(&file).await.map_err(wire_error)?);
                }
                StdioTarget::Closed => close_child_descriptor(&mut cmd, libc::STDOUT_FILENO),
            }
            match plan.stderr {
                StdioTarget::Pipeline => {
                    cmd.stderr(Stdio::piped());
                    stderr_is_data = true;
                }
                StdioTarget::Diagnostic => {
                    cmd.stderr(Stdio::piped());
                }
                StdioTarget::File(file) => {
                    cmd.stderr(duplicate_plan_file(&file).await.map_err(wire_error)?);
                }
                StdioTarget::Closed => close_child_descriptor(&mut cmd, libc::STDERR_FILENO),
            }
        }
    } else if is_interactive {
        if has_next {
            cmd.stdout(Stdio::piped());
        } else if let Some(fd) = fshell_engine::orig_stdout_fd() {
            let duped = unsafe { libc::dup(fd) };
            if duped >= 0 {
                cmd.stdout(unsafe { Stdio::from_raw_fd(duped) });
            } else {
                cmd.stdout(Stdio::inherit());
            }
        } else {
            cmd.stdout(Stdio::inherit());
        }
        if let Some(fd) = fshell_engine::orig_stderr_fd() {
            let duped = unsafe { libc::dup(fd) };
            if duped >= 0 {
                cmd.stderr(unsafe { Stdio::from_raw_fd(duped) });
            } else {
                cmd.stderr(Stdio::inherit());
            }
        } else {
            cmd.stderr(Stdio::inherit());
        }
    } else {
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
    }

    let debug_fg = std::env::var("FSH_DEBUG_FG").is_ok();
    if debug_fg {
        let isatty_in = unsafe { libc::isatty(libc::STDIN_FILENO) };
        let isatty_out = unsafe { libc::isatty(libc::STDOUT_FILENO) };
        eprintln!(
            "[FSH_DEBUG_FG] run_external: name={}, is_interactive={}, env.is_captured={}, in_rx.is_none={}, has_next={}, isatty_in={}, isatty_out={}",
            name,
            is_interactive,
            env.is_captured,
            in_rx.is_none(),
            has_next,
            isatty_in,
            isatty_out
        );
    }

    if debug_fg {
        eprintln!("[FSH_DEBUG_FG] parent: about to spawn child");
    }

    if let Some(confinement) = &confinement {
        confinement.install(&mut cmd);
    }

    // Create the terminal guard to handle raw mode disabling and restoration
    let _guard = InteractiveTerminalGuard::new(has_controlling_terminal && pipeline_job.is_none());

    let mut spawn_span = env.trace.span(
        env.trace_context,
        "external.spawn",
        env.trace_mode,
        serde_json::Map::new(),
    );
    let spawn_result =
        spawn_external_command(&mut cmd, pipeline_job.as_deref(), has_controlling_terminal);
    if let Some(trace_span) = spawn_span.take() {
        trace_span.finish(if spawn_result.is_ok() {
            fshell_engine::trace::SpanOutcome::Ok
        } else {
            fshell_engine::trace::SpanOutcome::Error
        });
    }
    let (mut child, job_pgid) = match spawn_result {
        Ok(child) => child,
        Err(e) => {
            if cnf_debug {
                eprintln!(
                    "[cnf_debug] {}:{}: spawn failed at {:?}, elapsed={:?}, error={}",
                    file!(),
                    line!(),
                    ext_start,
                    ext_start.elapsed(),
                    e
                );
            }
            if e.raw_os_error() == Some(libc::ENOENT) {
                // Size-unit hint: `ls | filter size > 100 KB` (with space) is parsed as
                // filter condition `size > 100` followed by a pipeline stage `KB`.
                // The size literal must be written without a space: `100KB`.
                if is_size_unit(name) {
                    return Err(Diagnostic::for_code(
                        ErrorCode::CommandNotFound,
                        format!("Command not found: {name}"),
                    )
                    .with_help(
                        "Hint: size literals must not have a space — use 100KB not 100 KB. Valid units: B, KB (1000), MB, GB, TB, PB, EB and KiB (1024), MiB, GiB, TiB, PiB, EiB, or shorthand K/M/G/T/P/E (1024-based). Example: ls | filter size > 10KB",
                    )
                    .with_fix_text(format!("remove the space: 100{name}"))
                    .maybe_with_span(span));
                }
                let cache_start = std::time::Instant::now();
                if let Some(suggestion) = lookup_cached(name) {
                    if cnf_debug {
                        eprintln!(
                            "[cnf_debug] {}:{}: lookup_cached hit suggestion={:?}, took={:?}",
                            file!(),
                            line!(),
                            suggestion,
                            cache_start.elapsed()
                        );
                    }
                    return Err(Diagnostic::for_code(
                        ErrorCode::CommandNotFound,
                        format!("Command not found: {name}"),
                    )
                    .with_suggestion(suggestion)
                    .with_help("Check the command spelling or install the package.")
                    .maybe_with_span(span));
                }
                if cnf_debug {
                    eprintln!(
                        "[cnf_debug] {}:{}: lookup_cached miss, took={:?}, spawning background search",
                        file!(),
                        line!(),
                        cache_start.elapsed()
                    );
                }
                spawn_background_search(name);
                let total_elapsed = ext_start.elapsed();
                if cnf_debug {
                    eprintln!(
                        "[cnf_debug] {}:{}: run_external returning ENOENT after {:?}",
                        file!(),
                        line!(),
                        total_elapsed
                    );
                }
                return Err(Diagnostic::for_code(
                    ErrorCode::CommandNotFound,
                    format!("Command not found: {name}"),
                )
                .with_help(
                    "Check the command name, PATH variable, or type `help` for available builtins.",
                )
                .maybe_with_span(span));
            }
            return Err(Diagnostic::for_code(
                ErrorCode::CommandNotExecutable,
                format!("Failed to spawn {name}: {e}"),
            )
            .with_help("Check that the file is executable and that its interpreter exists.")
            .maybe_with_span(span));
        }
    };
    // `Command` keeps its stdio handles until it is dropped or replaced, so the
    // parent's duplicates stay open across the wait unless released here. That
    // holds a merged pipe's write end open and the reader never sees EOF.
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    drop(merged_writer.take());

    let _cursor_state_guard = CursorStateGuard::new(has_controlling_terminal);

    let pid = child.id() as i32;
    let mut io_span = env.trace.span(
        env.trace_context,
        "external.io",
        env.trace_mode,
        serde_json::Map::new(),
    );
    let output_cancelled = Arc::new(AtomicBool::new(false));
    let mut io_tasks = Vec::new();
    if let Some(reader) = merged_reader.take() {
        io_tasks.push(tokio::spawn(forward_raw_bytes(
            reader,
            tx.clone(),
            env.clone(),
            pid,
            output_cancelled.clone(),
        )));
    }
    if debug_fg {
        eprintln!("[FSH_DEBUG_FG] parent: child spawned pid={}", pid);
    }

    // Register job in active list - collect once, reuse
    let cmd_str = format!("{} {}", name, arg_strs.join(" "));

    let job_id = {
        // Every stage of a pipeline belongs to one job, even when an earlier
        // stage has already finished by the time a later one joins.
        let pipeline_id = pipeline_job
            .as_ref()
            .map(|job| job.job_id.load(Ordering::Acquire))
            .filter(|id| *id != 0);
        let id = env.job_control.add_process(fshell_engine::jobs::Launch {
            pgid: job_pgid,
            pid,
            command: &cmd_str,
            last_stage: env.is_last_stage,
            id: pipeline_id,
            disposition: fshell_engine::jobs::Disposition::Foreground,
        });
        if let Some(job) = &pipeline_job {
            let _ = job
                .job_id
                .compare_exchange(0, id, Ordering::AcqRel, Ordering::Acquire);
        }
        if has_controlling_terminal {
            let _ = env.set_foreground_job(Some(id));
        }
        id
    };

    // Child stdio is a pipe, not a regular file. Register nonblocking readiness
    // once instead of dispatching every read/write through Tokio's file pool.
    // Prepare all descriptors before starting tasks so failed registration owns
    // and closes its partial setup, then follows the normal joined wait boundary.
    let pipes = (|| {
        let stdin = child
            .stdin
            .take()
            .map(|fd| tokio::net::unix::pipe::Sender::from_owned_fd(fd.into()))
            .transpose()?;
        let stdout = child
            .stdout
            .take()
            .map(|fd| tokio::net::unix::pipe::Receiver::from_owned_fd(fd.into()))
            .transpose()?;
        let stderr = child
            .stderr
            .take()
            .map(|fd| tokio::net::unix::pipe::Receiver::from_owned_fd(fd.into()))
            .transpose()?;
        Ok::<_, std::io::Error>((stdin, stdout, stderr))
    })();
    let (stdin, stdout, stderr, io_setup_error) = match pipes {
        Ok((stdin, stdout, stderr)) => (stdin, stdout, stderr, None),
        Err(error) => {
            drop(child.stdin.take());
            drop(child.stdout.take());
            drop(child.stderr.take());
            // SAFETY: this is the spawned pipeline's child process group, not
            // the shell's group. A failed I/O setup cannot leave children alive.
            unsafe {
                libc::kill(-job_pgid, libc::SIGKILL);
            }
            (
                None,
                None,
                None,
                Some(Diagnostic::for_code(
                    ErrorCode::CommandFailed,
                    format!("failed to register child I/O pipes: {error}"),
                )),
            )
        }
    };

    // Pipe upstream inputs into process stdin, capture stdout/stderr (piped mode only)
    if let Some(mut rx) = in_rx.take()
        && let Some(mut async_stdin) = stdin
    {
        let cmd_name = name.to_string();
        io_tasks.push(tokio::spawn(async move {
            while let Some(payload) = rx.recv().await {
                match payload {
                    PipelinePayload::Data(val_arc) => {
                        let bytes = coerce_val_to_bytes_for_cmd(&val_arc, &cmd_name);
                        if async_stdin.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    PipelinePayload::Bytes(b) => {
                        if async_stdin.write_all(&b).await.is_err() {
                            break;
                        }
                    }
                    PipelinePayload::Control(_) => {}
                }
            }
        }));
    }

    // Capture process stdout & stream line-by-line (when stdout was piped)
    if let Some(mut async_stdout) = stdout {
        let tx_clone = tx.clone();
        let name_owned = name.to_string();
        let args_strs = arg_strs.clone();
        let json_auto_parse = env.options.read().json_auto_parse;
        let env_clone = env.clone();
        let is_structured = structured::is_known_structured_command(&name_owned, &args_strs);
        // Decoding an external command's stdout into a typed value only makes sense
        // when a downstream stage actually consumes a value. At the terminal
        // boundary the command's own bytes must survive verbatim: re-serialising
        // whatever happened to parse as JSON rewrote the output (`{"a":1}` came
        // back in fsh's tagged form and `[1,2]` became two lines), which breaks
        // composability with every ordinary Unix tool that speaks JSON.
        let auto_parse_json = json_auto_parse && has_next;
        let decode_into_value = env.downstream_input() != fshell_engine::InputPreference::Bytes
            && (is_structured || auto_parse_json);
        let output_cancelled_clone = output_cancelled.clone();
        io_tasks.push(tokio::spawn(async move {
            use structured::{ParseResult, ParseState};
            use tokio::io::AsyncBufReadExt;

            if !decode_into_value {
                forward_raw_bytes(
                    async_stdout,
                    tx_clone,
                    env_clone,
                    pid,
                    output_cancelled_clone,
                )
                .await;
            } else {
                let mut reader = tokio::io::BufReader::new(&mut async_stdout);
                let mut buf = Vec::new();
                let mut parse_state = ParseState::default();
                loop {
                    let n = match reader.read_until(b'\n', &mut buf).await {
                        Ok(n) => n,
                        Err(_) => {
                            if !output_cancelled_clone.swap(true, Ordering::AcqRel) {
                                terminate_process_group(pid);
                            }
                            break;
                        }
                    };
                    if n == 0 {
                        break;
                    }
                    // Try decoding as UTF-8 line first
                    let val = match std::str::from_utf8(&buf) {
                        Ok(s) => {
                            let line = s.trim_end_matches(&['\r', '\n'][..]);
                            let trimmed = line.trim();
                            // Try structured parsers first. Blank lines are preserved as
                            // empty string values (a user piping `printf "a\n\nb\n" | count`
                            // expects 3 lines, not 1) rather than being silently dropped.
                            match structured::parse_line(
                                &name_owned,
                                &args_strs,
                                trimmed,
                                &mut parse_state,
                            ) {
                                ParseResult::Data(val) => val,
                                ParseResult::Header => {
                                    buf.clear();
                                    continue;
                                }
                                ParseResult::Fallthrough => {
                                    // Fall back to existing JSON detection
                                    if auto_parse_json
                                        && ((trimmed.starts_with('{') && trimmed.ends_with('}'))
                                            || (trimmed.starts_with('[') && trimmed.ends_with(']')))
                                    {
                                        if let Ok(json_val) =
                                            serde_json::from_str::<serde_json::Value>(trimmed)
                                        {
                                            parse_json_value(json_val)
                                        } else {
                                            Val::String(line.to_string())
                                        }
                                    } else {
                                        Val::String(line.to_string())
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            // Binary data / non-UTF8 payload: preserve exact bytes as Val::Blob
                            Val::Blob(buf.clone())
                        }
                    };
                    buf.clear();
                    if fshell_engine::send_with_backpressure(
                        &env_clone,
                        &tx_clone,
                        PipelinePayload::Data(Arc::new(val)),
                    )
                    .await
                    .is_err()
                    {
                        // Channel closed (downstream consumer exited, e.g. `head` finished).
                        if !output_cancelled_clone.swap(true, Ordering::AcqRel) {
                            terminate_process_group(pid);
                        }
                        break;
                    }
                }
            }
        }));
    }

    if let Some(async_stderr) = stderr {
        let tx_diag = tx.clone();
        let stderr_limit = if stderr_is_data {
            usize::MAX
        } else {
            env.options.read().stderr_max_bytes
        };
        let output_cancelled_clone = output_cancelled.clone();
        let stderr_env = env.clone();
        io_tasks.push(tokio::spawn(async move {
            if let Err(error) = stderr::forward(async_stderr, tx_diag, stderr_limit).await {
                if error.kind() != std::io::ErrorKind::BrokenPipe {
                    stderr_env.record_stage_failure(fshell_core::diagnostic::Diagnostic::engine(
                        fshell_core::diagnostic::ErrorCode::ShellIoError,
                        format!("external command stderr could not be read: {error}"),
                    ));
                }
                if !output_cancelled_clone.swap(true, Ordering::AcqRel) {
                    terminate_process_group(pid);
                }
            }
        }));
    }

    // Waiting for the process and forwarding its output are one completion
    // boundary. The waitpid implementation owns job-control bookkeeping, so
    // keep it on the blocking pool while the async I/O tasks continue draining
    // stdout/stderr concurrently.
    let wait_env = env.clone();
    let pipeline_wait = pipeline_job.is_some();
    let leads_group = pipeline_job.as_ref().is_some_and(|job| job.is_leader(pid));
    let mut wait_span = env.trace.span(
        env.trace_context,
        "external.wait",
        env.trace_mode,
        serde_json::Map::new(),
    );
    let wait_task = tokio::task::spawn_blocking(move || {
        if pipeline_wait {
            fshell_engine::wait_for_pipeline_stage_sync(&wait_env, pid, job_id, leads_group)
        } else {
            fshell_engine::wait_for_job_sync(&wait_env, pid, job_id, has_controlling_terminal)
        }
    });
    let wait_result = wait_task.await.map_err(|error| {
        Diagnostic::for_code(
            ErrorCode::CommandFailed,
            format!("external command waiter failed: {error}"),
        )
    });
    if let Some(mut trace_span) = wait_span.take() {
        if let Ok(exit_code) = &wait_result {
            trace_span.add_attr("exit_code", *exit_code);
        }
        trace_span.finish(if wait_result.is_ok() {
            fshell_engine::trace::SpanOutcome::Ok
        } else {
            fshell_engine::trace::SpanOutcome::Error
        });
    }
    let _exit_code = wait_result?;

    let child_suspended = matches!(
        env.job_control.jobs.read().process_state(pid),
        Some(fshell_engine::jobs::ProcessState::Stopped { .. })
    );
    if child_suspended {
        // A stopped child keeps its pipe descriptors open, so output readers
        // and upstream writers cannot reach EOF until it resumes. Release the
        // stage's pipe tasks now; the group is retained for `fg`/`bg`.
        for task in &io_tasks {
            task.abort();
        }
        for task in io_tasks {
            let _ = task.await;
        }
        if let Some(trace_span) = io_span.take() {
            trace_span.finish(fshell_engine::trace::SpanOutcome::Cancelled);
        }
        return Ok(());
    }

    // Do not let a stage resolve while an output task still owns a sender. The
    // final sender drop is what closes the pipeline stream, so awaiting every
    // task gives callers a precise guarantee: command completion means all
    // child output and diagnostics have been delivered or explicitly failed.
    let mut io_error = None;
    for task in io_tasks {
        if let Err(error) = task.await {
            env.record_stage_failure(fshell_core::diagnostic::Diagnostic::engine(
                fshell_core::diagnostic::ErrorCode::ShellIoError,
                format!("external command I/O task failed: {error}"),
            ));
            io_error = Some(Diagnostic::for_code(
                ErrorCode::CommandFailed,
                format!("external command I/O task failed: {error}"),
            ));
        }
    }
    if let Some(error) = io_error.or(io_setup_error) {
        if let Some(trace_span) = io_span.take() {
            trace_span.finish(fshell_engine::trace::SpanOutcome::Error);
        }
        return Err(error);
    }
    if let Some(trace_span) = io_span.take() {
        trace_span.finish(fshell_engine::trace::SpanOutcome::Ok);
    }

    if cnf_debug {
        eprintln!(
            "[cnf_debug] {}:{}: run_external success after {:?}",
            file!(),
            line!(),
            ext_start.elapsed()
        );
    }
    Ok(())
}

fn parse_json_value(json: serde_json::Value) -> Val {
    match json {
        serde_json::Value::Null => Val::Null,
        serde_json::Value::Bool(b) => Val::Bool(b),
        serde_json::Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                Val::Int(i)
            } else if let Some(f) = num.as_f64() {
                Val::Float(f)
            } else {
                Val::Null
            }
        }
        serde_json::Value::String(s) => Val::String(s),
        serde_json::Value::Array(arr) => Val::List(arr.into_iter().map(parse_json_value).collect()),
        serde_json::Value::Object(obj) => {
            let mut map = indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            for (k, v) in obj {
                map.insert(ustr::ustr(&k), parse_json_value(v));
            }
            Val::Map(map)
        }
    }
}

pub fn init(env: &Env) {
    env.set_async_fallback_handler(Arc::new(|name, args, in_rx, env, tx, has_next, span| {
        let name = name.to_string();
        Box::pin(async move { run_external(&name, args, in_rx, &env, tx, has_next, span).await })
    }));
    env.set_exec_handler(Arc::new(exec_external));
}

fn is_size_unit(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "b" | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "pb"
            | "eb"
            | "kib"
            | "mib"
            | "gib"
            | "tib"
            | "pib"
            | "eib"
            | "k"
            | "m"
            | "g"
            | "t"
            | "p"
            | "e"
    )
}

fn extract_host_from_arg(arg: &str) -> Option<String> {
    if let Some(pos) = arg.find("://") {
        let rest = &arg[pos + 3..];
        let end = rest.find(['/', ':', '?']).unwrap_or(rest.len());
        let host = &rest[..end];
        return Some(host.to_string());
    }
    if let Some(pos) = arg.find('@')
        && let Some(colon_pos) = arg[pos..].find(':')
    {
        let host = &arg[pos + 1..pos + colon_pos];
        if !host.is_empty() && host.contains('.') {
            return Some(host.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::approx_constant)]
    use super::*;
    use fshell_core::FxIndexMap;
    use fshell_hash::FxBuildHasher;
    // coerce_val_to_bytes: per-variant tests
    #[test]
    fn test_coerce_null() {
        let bytes = coerce_val_to_bytes(&Val::Null);
        assert_eq!(bytes, b"");
    }

    #[test]
    fn test_coerce_bool_true() {
        let bytes = coerce_val_to_bytes(&Val::Bool(true));
        assert_eq!(bytes, b"true");
    }

    #[test]
    fn test_coerce_bool_false() {
        let bytes = coerce_val_to_bytes(&Val::Bool(false));
        assert_eq!(bytes, b"false");
    }

    #[test]
    fn test_coerce_int_zero() {
        assert_eq!(coerce_val_to_bytes(&Val::Int(0)), b"0\n");
    }

    #[test]
    fn test_coerce_int_positive() {
        assert_eq!(coerce_val_to_bytes(&Val::Int(42)), b"42\n");
    }

    #[test]
    fn test_coerce_int_negative() {
        assert_eq!(coerce_val_to_bytes(&Val::Int(-7)), b"-7\n");
    }

    #[test]
    fn test_coerce_int_large() {
        assert_eq!(
            coerce_val_to_bytes(&Val::Int(i64::MAX)),
            format!("{}\n", i64::MAX).as_bytes()
        );
    }

    #[test]
    fn test_coerce_float_zero() {
        assert_eq!(coerce_val_to_bytes(&Val::Float(0.0)), b"0\n");
    }

    #[test]
    fn test_coerce_float_pi() {
        assert_eq!(coerce_val_to_bytes(&Val::Float(3.14)), b"3.14\n");
    }

    #[test]
    fn test_coerce_float_negative() {
        assert_eq!(coerce_val_to_bytes(&Val::Float(-2.5)), b"-2.5\n");
    }

    #[test]
    fn test_coerce_string_hello() {
        assert_eq!(coerce_val_to_bytes(&Val::String("hello".into())), b"hello");
    }

    #[test]
    fn test_coerce_string_empty() {
        assert_eq!(coerce_val_to_bytes(&Val::String(String::new())), b"");
    }

    #[test]
    fn test_coerce_list_empty() {
        assert_eq!(coerce_val_to_bytes(&Val::List(vec![])), b"");
    }

    #[test]
    fn test_coerce_flat_list() {
        let list = Val::List(vec![Val::Int(10), Val::String("test".to_string())]);
        let bytes = coerce_val_to_bytes(&list);
        assert_eq!(bytes, b"10\ntest\n");
    }

    #[test]
    fn test_coerce_list_mixed_types() {
        let list = Val::List(vec![
            Val::Null,
            Val::Bool(true),
            Val::Int(5),
            Val::String("hi".into()),
        ]);
        let bytes = coerce_val_to_bytes(&list);
        // Null and Bool go through the "other" branch (serde_json), Int and String have dedicated arms
        assert_eq!(bytes, b"\ntrue\n5\nhi\n");
    }

    #[test]
    fn test_coerce_list_nested() {
        let list = Val::List(vec![Val::List(vec![Val::Int(1), Val::Int(2)])]);
        let bytes = coerce_val_to_bytes(&list);
        assert_eq!(bytes, b"1\n2\n");
    }

    #[test]
    fn test_coerce_list_nested_deep() {
        let list = Val::List(vec![
            Val::Int(1),
            Val::List(vec![
                Val::String("a".into()),
                Val::List(vec![Val::Float(3.0)]),
            ]),
        ]);
        let bytes = coerce_val_to_bytes(&list);
        assert_eq!(bytes, b"1\na\n3\n");
    }

    #[test]
    fn test_coerce_map_empty() {
        let map = Val::Map(FxIndexMap::with_hasher(FxBuildHasher::default()));
        assert_eq!(coerce_val_to_bytes(&map), b"{}");
    }

    #[test]
    fn test_coerce_map_single_entry() {
        let mut m = FxIndexMap::with_hasher(FxBuildHasher::default());
        m.insert(ustr("x"), Val::Int(10));
        let val = Val::Map(m);
        assert_eq!(coerce_val_to_bytes(&val), b"{\"x\":10}");
    }

    #[test]
    fn test_coerce_map_multi_entry() {
        let mut m = FxIndexMap::with_hasher(FxBuildHasher::default());
        m.insert(ustr("a"), Val::Int(1));
        m.insert(ustr("b"), Val::String("hello".into()));
        let val = Val::Map(m);
        assert_eq!(coerce_val_to_bytes(&val), b"{\"a\":1,\"b\":\"hello\"}");
    }

    #[test]
    fn test_coerce_map_various_values() {
        let mut m = FxIndexMap::with_hasher(FxBuildHasher::default());
        m.insert(ustr("null"), Val::Null);
        m.insert(ustr("flag"), Val::Bool(true));
        m.insert(ustr("pi"), Val::Float(3.14));
        let val = Val::Map(m);
        assert_eq!(
            coerce_val_to_bytes(&val),
            b"{\"null\":null,\"flag\":true,\"pi\":3.14}"
        );
    }

    #[test]
    fn test_coerce_empty_record_keeps_its_line() {
        assert_eq!(
            coerce_val_to_bytes_for_cmd(&Val::String(String::new()), "git"),
            b"\n"
        );
        assert_eq!(
            coerce_val_to_bytes_for_cmd(&Val::String("text".to_string()), "git"),
            b"text\n"
        );
        assert_eq!(
            coerce_val_to_bytes_for_cmd(&Val::String("text\n".to_string()), "git"),
            b"text\n"
        );
    }

    #[test]
    fn test_coerce_blob_for_cmd_is_unframed() {
        let blob = Val::Blob(vec![0x00, 0x01, 0xff, b'A', b'\n', b'B']);
        assert_eq!(
            coerce_val_to_bytes_for_cmd(&blob, "cat"),
            vec![0x00, 0x01, 0xff, b'A', b'\n', b'B']
        );
    }

    #[test]
    fn test_coerce_blob() {
        let blob = Val::Blob(vec![65, 66, 67]);
        let bytes = coerce_val_to_bytes(&blob);
        assert_eq!(bytes, b"ABC");
    }

    #[test]
    fn test_coerce_blob_empty() {
        let blob = Val::Blob(vec![]);
        let bytes = coerce_val_to_bytes(&blob);
        assert_eq!(bytes, b"");
    }

    #[test]
    fn test_coerce_datetime() {
        let dt: Val = serde_json::from_str(r#"{"type":"DateTime","value":"2024-06-15T10:30:00Z"}"#)
            .expect("DateTime fixture must deserialize");
        let bytes = coerce_val_to_bytes(&dt);
        assert_eq!(bytes, dt.to_text().as_bytes());
    }

    #[test]
    fn test_coerce_capability() {
        let cap: Val = serde_json::from_str(r#"{"type":"Capability","value":{"ReadDir":"/tmp"}}"#)
            .expect("Capability fixture must deserialize");
        let bytes = coerce_val_to_bytes(&cap);
        assert_eq!(bytes, cap.to_text().as_bytes());
    }

    #[test]
    fn test_coerce_object_graph() {
        let og: Val = serde_json::from_str(
            r#"{"type":"ObjectGraph","value":{"root":0,"graph":{"nodes":{},"edges":{}}}}"#,
        )
        .expect("ObjectGraph fixture must deserialize");
        let bytes = coerce_val_to_bytes(&og);
        assert_eq!(bytes, b"ObjectGraph(0)");
    }
    // parse_json_value (private helper)
    #[test]
    fn test_parse_json_null() {
        assert_eq!(super::parse_json_value(serde_json::Value::Null), Val::Null);
    }

    #[test]
    fn test_parse_json_bool() {
        assert_eq!(
            super::parse_json_value(serde_json::Value::Bool(true)),
            Val::Bool(true)
        );
        assert_eq!(
            super::parse_json_value(serde_json::Value::Bool(false)),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_parse_json_int() {
        assert_eq!(
            super::parse_json_value(serde_json::Value::Number(42.into())),
            Val::Int(42)
        );
        assert_eq!(
            super::parse_json_value(serde_json::Value::Number((-7).into())),
            Val::Int(-7)
        );
        assert_eq!(
            super::parse_json_value(serde_json::Value::Number(0.into())),
            Val::Int(0)
        );
    }

    #[test]
    fn test_parse_json_float() {
        assert_eq!(
            super::parse_json_value(serde_json::Value::Number(
                serde_json::Number::from_f64(3.14).expect("finite float must be a JSON number")
            )),
            Val::Float(3.14)
        );
    }

    #[test]
    fn test_parse_json_string() {
        assert_eq!(
            super::parse_json_value(serde_json::Value::String("hello".into())),
            Val::String("hello".into())
        );
        assert_eq!(
            super::parse_json_value(serde_json::Value::String(String::new())),
            Val::String(String::new())
        );
    }

    #[test]
    fn test_parse_json_array() {
        let arr = serde_json::Value::Array(vec![
            serde_json::Value::Number(1.into()),
            serde_json::Value::String("two".into()),
            serde_json::Value::Bool(true),
        ]);
        let expected = Val::List(vec![
            Val::Int(1),
            Val::String("two".into()),
            Val::Bool(true),
        ]);
        assert_eq!(super::parse_json_value(arr), expected);
    }

    #[test]
    fn test_parse_json_array_empty() {
        assert_eq!(
            super::parse_json_value(serde_json::Value::Array(vec![])),
            Val::List(vec![])
        );
    }

    #[test]
    fn test_parse_json_object() {
        let mut obj = serde_json::Map::new();
        obj.insert("name".into(), serde_json::Value::String("Alice".into()));
        obj.insert("age".into(), serde_json::Value::Number(30.into()));
        let result = super::parse_json_value(serde_json::Value::Object(obj));

        let mut expected_map = FxIndexMap::with_hasher(FxBuildHasher::default());
        expected_map.insert(ustr("name"), Val::String("Alice".into()));
        expected_map.insert(ustr("age"), Val::Int(30));
        assert_eq!(result, Val::Map(expected_map));
    }

    #[test]
    fn test_parse_json_object_empty() {
        assert_eq!(
            super::parse_json_value(serde_json::Value::Object(serde_json::Map::new())),
            Val::Map(FxIndexMap::with_hasher(FxBuildHasher::default()))
        );
    }

    #[test]
    fn test_parse_json_nested() {
        let mut inner = serde_json::Map::new();
        inner.insert("b".into(), serde_json::Value::Number(2.into()));
        let mut outer = serde_json::Map::new();
        outer.insert("inner".into(), serde_json::Value::Object(inner));
        outer.insert(
            "items".into(),
            serde_json::Value::Array(vec![
                serde_json::Value::Number(1.into()),
                serde_json::Value::String("x".into()),
            ]),
        );
        let result = super::parse_json_value(serde_json::Value::Object(outer));

        let mut inner_map = FxIndexMap::with_hasher(FxBuildHasher::default());
        inner_map.insert(ustr("b"), Val::Int(2));
        let mut outer_map = FxIndexMap::with_hasher(FxBuildHasher::default());
        outer_map.insert(ustr("inner"), Val::Map(inner_map));
        outer_map.insert(
            ustr("items"),
            Val::List(vec![Val::Int(1), Val::String("x".into())]),
        );
        assert_eq!(result, Val::Map(outer_map));
    }
    // Edge cases
    #[test]
    fn test_coerce_special_floats() {
        assert_eq!(coerce_val_to_bytes(&Val::Float(f64::NAN)), b"NaN\n");
        assert_eq!(coerce_val_to_bytes(&Val::Float(f64::INFINITY)), b"inf\n");
        assert_eq!(
            coerce_val_to_bytes(&Val::Float(f64::NEG_INFINITY)),
            b"-inf\n"
        );
    }

    #[test]
    fn test_coerce_long_string() {
        let long = "a".repeat(10_000);
        let bytes = coerce_val_to_bytes(&Val::String(long.clone()));
        assert_eq!(bytes.len(), 10_000);
        assert_eq!(bytes, long.as_bytes());
    }

    #[test]
    fn test_coerce_string_unicode() {
        let s = "héllo wörld!";
        assert_eq!(coerce_val_to_bytes(&Val::String(s.into())), s.as_bytes());
    }

    #[test]
    fn test_coerce_list_nested_maps() {
        let mut inner = FxIndexMap::with_hasher(FxBuildHasher::default());
        inner.insert(ustr("k"), Val::Int(99));
        let inner_map = Val::Map(inner);
        let list = Val::List(vec![inner_map.clone(), Val::String("end".into())]);
        let bytes = coerce_val_to_bytes(&list);
        assert_eq!(bytes, b"{\"k\":99}\nend\n");
    }

    #[test]
    fn test_coerce_map_with_list_value() {
        let mut m = FxIndexMap::with_hasher(FxBuildHasher::default());
        m.insert(ustr("nums"), Val::List(vec![Val::Int(1), Val::Int(2)]));
        let val = Val::Map(m);
        assert_eq!(coerce_val_to_bytes(&val), b"{\"nums\":[1,2]}");
    }

    #[test]
    fn test_parse_json_large_number() {
        let large: i64 = 9_007_199_254_740_992; // 2^53, fits in i64
        let json_val = serde_json::Value::Number(serde_json::Number::from(large));
        assert_eq!(super::parse_json_value(json_val), Val::Int(large));
    }

    #[test]
    fn test_parse_json_negative_int() {
        let json_val = serde_json::Value::Number(serde_json::Number::from(-1i64));
        assert_eq!(super::parse_json_value(json_val), Val::Int(-1));
    }

    #[test]
    fn test_coerce_list_mixed_with_map() {
        let mut m = FxIndexMap::with_hasher(FxBuildHasher::default());
        m.insert(ustr("key"), Val::Bool(false));
        let map_val = Val::Map(m);
        let list = Val::List(vec![Val::Int(7), map_val.clone()]);
        let bytes = coerce_val_to_bytes(&list);
        assert_eq!(bytes, b"7\n{\"key\":false}\n");
    }

    #[test]
    fn test_coerce_list_large() {
        let items: Vec<Val> = (0..100).map(Val::Int).collect();
        let bytes = coerce_val_to_bytes(&Val::List(items));
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 100);
        assert_eq!(lines[0], "0");
        assert_eq!(lines[99], "99");
    }

    #[test]
    fn test_coerce_val_to_bytes_for_cmd_json() {
        let val = Val::Int(42);
        let bytes_jq = coerce_val_to_bytes_for_cmd(&val, "jq");
        assert_eq!(bytes_jq, b"42\n");

        let mut map_inner = FxIndexMap::with_hasher(FxBuildHasher::default());
        map_inner.insert(ustr("key"), Val::String("val".into()));
        let map_val = Val::Map(map_inner);
        let bytes_curl = coerce_val_to_bytes_for_cmd(&map_val, "curl");
        assert_eq!(bytes_curl, b"{\"key\":\"val\"}\n");
    }

    #[test]
    fn test_coerce_val_to_bytes_for_cmd_text() {
        let val = Val::Int(42);
        let bytes_grep = coerce_val_to_bytes_for_cmd(&val, "grep");
        assert_eq!(bytes_grep, b"42\n");

        let list_val = Val::List(vec![Val::Int(1), Val::Int(2)]);
        let bytes_rg = coerce_val_to_bytes_for_cmd(&list_val, "rg");
        assert_eq!(bytes_rg, b"1\n2\n");

        let bytes_fallback =
            coerce_val_to_bytes_for_cmd(&Val::String("hello".into()), "unknown_cmd");
        assert_eq!(bytes_fallback, b"hello\n");
    }
}
