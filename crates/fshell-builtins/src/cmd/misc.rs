// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::error::BuiltinError;
use crate::utils::{get_home_dir, val_to_display_string};
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, Choice, CommandSpec, Contract, Example, Flag, FlagValue, OptionSyntax, Positional,
    Shadowing, Signature, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use nu_ansi_term::Color;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

fn find_workspace_root() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("FSHELL_SOURCE") {
        let p = PathBuf::from(path);
        if p.join("Cargo.toml").exists() {
            return Some(p);
        }
    }

    let mut dir = std::env::current_exe().ok()?;
    while dir.pop() {
        let cargo_toml = dir.join("Cargo.toml");
        if cargo_toml.exists() {
            let contains_fshell = std::fs::read_to_string(&cargo_toml)
                .map(|content| content.contains("fshell"))
                .unwrap_or(false);
            if contains_fshell {
                return Some(dir);
            }
        }
    }

    option_env!("FSHELL_WORKSPACE_ROOT")
        .filter(|p| PathBuf::from(p).join("Cargo.toml").exists())
        .map(PathBuf::from)
}

fn clone_workspace_root(env: &Env) -> Result<PathBuf, Diagnostic> {
    let repo_url = option_env!("FSHELL_REPO_URL").unwrap_or("https://github.com/FraSharp/fshell");

    let home = get_home_dir().ok_or("Could not determine home directory")?;
    let cache_dir = home.join(".cache").join("fsh").join("src");

    std::fs::create_dir_all(&cache_dir).map_err(|e| {
        fshell_core::diagnostic::Diagnostic::from_io(
            format!("cannot create cache directory {}", cache_dir.display()),
            &e,
        )
    })?;

    let _terminal = fshell_engine::lend_terminal_to_child(env)?;
    let cargo_toml = cache_dir.join("Cargo.toml");
    if cargo_toml.exists() {
        let status = std::process::Command::new("git")
            .args(["pull", "--ff-only"])
            .current_dir(&cache_dir)
            .status()
            .map_err(|e| {
                fshell_core::diagnostic::Diagnostic::from_io("Failed to run git pull", &e)
            })?;
        if !status.success() {
            return Err(BuiltinError::CommandFailed {
                cmd: "git".into(),
                status: status.code().unwrap_or(-1),
                stderr: "git pull failed".into(),
            }
            .into());
        }
    } else {
        let status = std::process::Command::new("git")
            .args(["clone", "--depth", "1", repo_url, "."])
            .current_dir(&cache_dir)
            .status()
            .map_err(|e| {
                fshell_core::diagnostic::Diagnostic::from_io("Failed to run git clone", &e)
            })?;
        if !status.success() {
            return Err(BuiltinError::CommandFailed {
                cmd: "git".into(),
                status: status.code().unwrap_or(-1),
                stderr: "git clone failed".into(),
            }
            .into());
        }
    }

    Ok(cache_dir)
}

const fn build_profile(short: char, long: &'static str, profile: &'static str) -> Flag {
    Flag {
        id: "profile",
        short: Some(short),
        long: Some(long),
        aliases: &[],
        value: FlagValue::Set(profile),
        description: "Rebuild with this cargo profile, then restart",
    }
}

pub static RELOAD: CommandSpec = CommandSpec {
    name: "reload",
    aliases: &[],
    summary: "Re-read the configuration, or restart the shell",
    description: "Applies the configuration again, as `config reload`: the options \
        that can be saved return to their defaults, then `settings.toml`, the saved \
        functions and `init.fsh` are applied. `--full` instead replaces the shell process \
        with a fresh `fsh` that keeps the variables, functions, capabilities, \
        hooks, options and directory. It refuses while a job the shell still \
        owns is running or suspended, naming the jobs; a disowned job keeps \
        running across the restart. The build options first rebuild fshell \
        from its source tree with cargo (`-b` in the profile of the running \
        binary) and then restart into the result. `-bd` and `-br` combine `-b` \
        with a profile.",
    signature: Signature {
        flags: &[
            Flag::switch(
                "full",
                None,
                Some("full"),
                "Restart the shell, keeping its state",
            ),
            Flag::switch(
                "build",
                Some('b'),
                Some("build"),
                "Rebuild fshell, then restart",
            ),
            build_profile('d', "build-debug", "debug"),
            build_profile('r', "build-release", "release"),
        ],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "reload",
            explanation: "Apply edits to settings.toml and init.fsh.",
        },
        Example {
            input: "reload -br",
            explanation: "Rebuild in release mode and restart into it.",
        },
    ],
    related: &["config"],
    contract: Contract::NONE,
};

pub fn reload_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    _tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let is_build_debug = args.text("profile") == Some("debug");
    let is_build_release = args.text("profile") == Some("release");
    let is_build = args.flag("build") || args.flag("profile");
    let is_full = is_build || args.flag("full");

    if !is_full {
        return crate::cmd::config::reload_configuration(env);
    }

    let jobs: Vec<(usize, String)> = env
        .job_control
        .jobs
        .read()
        .jobs()
        .filter(|job| !job.disowned)
        .map(|job| (job.id, job.command.clone()))
        .collect();
    if !jobs.is_empty() {
        let named: Vec<String> = jobs
            .iter()
            .map(|(id, command)| format!("[{id}] {command}"))
            .collect();
        let (noun, verb, them, kill) = if jobs.len() == 1 {
            ("job", "is", "it", format!("kill %{}", jobs[0].0))
        } else {
            ("jobs", "are", "them", "kill %N".to_string())
        };
        return Err(Diagnostic::for_code(
            ErrorCode::General,
            format!(
                "reload: {} {noun} {verb} still running: {}",
                jobs.len(),
                named.join(", ")
            ),
        )
        .with_help(format!(
            "wait for {them}, end {them} with `{kill}`, or `disown` {them} to keep {them} running across the restart"
        ))
        .maybe_with_span(span));
    }

    if is_build {
        let workspace_root = match find_workspace_root() {
            Some(root) => root,
            None => clone_workspace_root(env)?,
        };

        let exe_str = env.exe_path.to_string_lossy();
        let is_release = if is_build_debug {
            false
        } else if is_build_release {
            true
        } else {
            exe_str.contains("/release/")
        };
        let profile = if is_release { "release" } else { "debug" };

        eprintln!(
            "  {}  rebuilding fshell ({profile})...",
            Color::Cyan.paint("•")
        );

        let mut cmd = std::process::Command::new("cargo");
        cmd.args(["build"]).current_dir(&workspace_root);
        if is_release {
            cmd.arg("--release");
        }
        cmd.stdout(std::process::Stdio::inherit());
        cmd.stderr(std::process::Stdio::inherit());

        let _terminal = fshell_engine::lend_terminal_to_child(env)?;
        let start = Instant::now();
        let build_result = match cmd.status() {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!(
                "compilation failed (exit code {})",
                status.code().unwrap_or(-1)
            )),
            Err(e) => Err(format!("failed to execute cargo build: {e}")),
        };
        let elapsed = start.elapsed();

        match build_result {
            Ok(()) => {
                println!(
                    "  {}  rebuilt fshell ({profile}, {:.1}s)",
                    Color::Green.paint("[ok]"),
                    elapsed.as_secs_f64()
                );
            }
            Err(e) => {
                eprintln!("  {}  build failed", Color::Red.paint("[!]"));
                return Err(BuiltinError::InternalError {
                    cmd: "reload".into(),
                    message: e.to_string(),
                    span,
                }
                .into());
            }
        }
    }

    let state = fshell_engine::handoff::HandoffState::capture(env);
    let handoff_path = fshell_engine::handoff::save_handoff(&state)?;
    let exe_str = env.exe_path.to_string_lossy().to_string();
    let handoff_str = handoff_path.to_string_lossy().to_string();

    let c_exe =
        std::ffi::CString::new(exe_str.as_bytes()).map_err(|_| "Null byte in executable path")?;
    let c_flag = std::ffi::CString::new("--handoff".as_bytes())
        .map_err(|_| "Null byte in --handoff flag")?;
    let c_path =
        std::ffi::CString::new(handoff_str.as_bytes()).map_err(|_| "Null byte in handoff path")?;

    let argv: Vec<*const libc::c_char> = vec![
        c_exe.as_ptr(),
        c_flag.as_ptr(),
        c_path.as_ptr(),
        std::ptr::null(),
    ];

    println!("  {}  restarting...", Color::Cyan.paint("->"));

    if let Some(trace_span) = env.trace.span(
        env.trace_context,
        "process.exec_replace",
        env.trace_mode,
        serde_json::Map::new(),
    ) {
        trace_span.finish(fshell_engine::trace::SpanOutcome::ExecReplaced);
    }
    env.trace.flush();
    fshell_engine::suspend_session_logging();
    // The successor inherits the terminal, so it must start cooked: a fresh
    // session saves the termios it finds as its own restore baseline.
    let _terminal = fshell_engine::cook_terminal_for_exec()?;
    // SAFETY: `argv` is null-terminated and holds pointers into the live
    // CStrings above, so execvp reads valid memory and replaces the process
    // image. The session logger is stopped and no job this shell still owns is
    // left, since one would have refused the restart; a disowned job keeps
    // running, as it does after `exec`. If execvp fails, the OS error is
    // returned to the caller.
    unsafe {
        libc::execvp(c_exe.as_ptr(), argv.as_ptr());
    }

    Err(Diagnostic::for_code(
        ErrorCode::CommandFailed,
        format!("execvp failed: {}", std::io::Error::last_os_error()),
    )
    .maybe_with_span(span))
}

pub static WHICH: CommandSpec = CommandSpec {
    name: "which",
    aliases: &[],
    summary: "Locate executables on PATH",
    description: "Emits the path of the first executable file named NAME in each \
        PATH directory, in order, and fails at the first name it cannot find.",
    signature: Signature {
        rest: Some(Positional {
            name: "NAME",
            kind: ValueKind::Text,
            description: "",
            required: true,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "which git",
        explanation: "The git executable a command would run.",
    }],
    related: &["type"],
    contract: Contract {
        shadows: Some(Shadowing::NONE),
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn which_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let mut paths = Vec::new();
    let current_path = Some(env.vars.read())
        .and_then(|vars| {
            vars.get("PATH").and_then(|v| {
                if let Val::String(s) = v {
                    if s.is_empty() { None } else { Some(s.clone()) }
                } else {
                    None
                }
            })
        })
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();

    for name in args.rest().iter().map(Val::to_text) {
        let mut found = false;
        for dir in current_path.split(':') {
            let path = env.resolve_path(dir).join(&name);
            if path.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(metadata) = path.metadata()
                        && metadata.permissions().mode() & 0o111 != 0
                    {
                        paths.push(path.to_string_lossy().to_string());
                        found = true;
                        break;
                    }
                }
                #[cfg(not(unix))]
                {
                    paths.push(path.to_string_lossy().to_string());
                    found = true;
                    break;
                }
            }
        }
        if !found {
            return Err(BuiltinError::NotFound {
                cmd: "which".into(),
                what: name.to_string(),
                span,
            }
            .into());
        }
    }

    tokio::spawn(async move {
        for p in paths {
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::String(p))))
                .await;
        }
    });

    Ok(())
}

pub static CAPS_PROFILE: CommandSpec = CommandSpec {
    name: "caps-profile",
    aliases: &[],
    summary: "Grant a capability profile from .fsh/caps.yaml",
    description: "Reads the nearest `.fsh/caps.yaml` in this directory or above. Without \
        PROFILE, lists the profiles it defines; with PROFILE, grants that profile's \
        capabilities for the session, asking first in strict mode.",
    signature: Signature {
        positionals: &[Positional {
            name: "PROFILE",
            kind: ValueKind::Text,
            description: "The profile to grant",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "caps-profile build",
        explanation: "Grant what the `build` profile lists.",
    }],
    related: &["caps-audit", "strict"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn caps_profile_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let args = args.operands();
    let mut curr = env.cwd();
    let mut caps_yaml_path = None;
    let mut base_dir = None;

    loop {
        let path = curr.join(".fsh/caps.yaml");
        if path.is_file() {
            caps_yaml_path = Some(path);
            base_dir = Some(curr.clone());
            break;
        }
        if !curr.pop() {
            break;
        }
    }

    let yaml_path = match caps_yaml_path {
        Some(p) => p,
        None => return Err("caps: No local capability profile found at .fsh/caps.yaml in current or parent directories".to_string().into()),
    };

    let content = std::fs::read_to_string(&yaml_path)
        .map_err(|e| format!("Failed to read {}: {}", yaml_path.display(), e))?;

    let base = base_dir.ok_or_else(|| "caps: no base directory found".to_string())?;

    let yaml_val: serde_yaml::Value = serde_yaml::from_str(&content)
        .map_err(|e| format!("Invalid YAML profile format: {}", e))?;

    let profiles_map = yaml_val
        .get("profiles")
        .and_then(|v| v.as_mapping())
        .ok_or_else(|| "Missing or invalid 'profiles' map in caps.yaml".to_string())?;

    let available_profiles: Vec<String> = profiles_map
        .keys()
        .filter_map(|k| k.as_str())
        .map(|s| s.to_string())
        .collect();

    if args.is_empty() {
        let msg = format!(
            "Available capability profiles in {}:\n{}",
            yaml_path.display(),
            available_profiles
                .iter()
                .map(|p| format!("  - {}", p))
                .collect::<Vec<_>>()
                .join("\n")
        );
        tokio::spawn(async move {
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::String(msg))))
                .await;
        });
        return Ok(());
    }

    let target_profile = &args[0].to_text();

    let profile_handles =
        fshell_capabilities::CapsRegistry::load_profile_from_yaml(&content, &base, target_profile)?;

    let is_strict = {
        let caps = env.caps.caps.read();
        caps.strict_mode
    };

    if is_strict {
        println!(
            "[!] Profile '{}' is requesting the following capabilities:",
            target_profile
        );
        for h in &profile_handles {
            println!("   - {:?}", h);
        }

        // An answer is a line, so it needs the terminal's own discipline even
        // while the session holds it raw for the line editor.
        let _cooked = fshell_engine::cook_terminal_for_reading()
            .map_err(|error| Diagnostic::from_io("caps: cannot prepare the terminal", &error))?;
        print!("   Approve profile? [y] Yes  [n] No (Default): ");
        use std::io::Write;
        let _ = std::io::stdout().flush();

        let mut input = String::new();
        if std::io::stdin().read_line(&mut input).is_err()
            || !input.trim().eq_ignore_ascii_case("y")
        {
            return Err(BuiltinError::Cancelled { cmd: "caps".into() }.into());
        }
    }

    {
        let mut caps = env.caps.caps.write();
        for handle in profile_handles {
            if !caps.grant(handle.clone()) {
                return Err(Diagnostic::for_code(
                    ErrorCode::CapabilityDenied,
                    format!("caps-profile: {handle} is beyond the script's approved manifest"),
                ));
            }
        }
    }

    let success_msg = format!(
        "Capability profile '{}' successfully applied.",
        target_profile
    );
    tokio::spawn(async move {
        let _ = tx
            .send(PipelinePayload::Data(Arc::new(Val::String(success_msg))))
            .await;
    });

    Ok(())
}

struct TestParser<'a> {
    args: &'a [Val],
    pos: usize,
    env: &'a Env,
}

impl<'a> TestParser<'a> {
    fn new(args: &'a [Val], env: &'a Env) -> Self {
        Self { args, pos: 0, env }
    }

    fn peek(&self) -> Option<&'a Val> {
        self.args.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Val> {
        if self.pos < self.args.len() {
            let res = &self.args[self.pos];
            self.pos += 1;
            Some(res)
        } else {
            None
        }
    }

    fn parse_or(&mut self) -> Result<bool, String> {
        let mut val = self.parse_and()?;
        while let Some(arg) = self.peek() {
            if val_to_display_string(arg) == "-o" {
                self.next();
                let right = self.parse_and()?;
                val = val || right;
            } else {
                break;
            }
        }
        Ok(val)
    }

    fn parse_and(&mut self) -> Result<bool, String> {
        let mut val = self.parse_primary()?;
        while let Some(arg) = self.peek() {
            if val_to_display_string(arg) == "-a" {
                self.next();
                let right = self.parse_primary()?;
                val = val && right;
            } else {
                break;
            }
        }
        Ok(val)
    }

    fn parse_primary(&mut self) -> Result<bool, String> {
        let Some(first) = self.next() else {
            return Ok(false);
        };

        let first_str = val_to_display_string(first);
        let first_ref = first_str.as_str();

        if first_ref == "(" {
            let val = self.parse_or()?;
            match self.next() {
                Some(p) if val_to_display_string(p) == ")" => {}
                _ => return Err("test: expected ')'".to_string()),
            }
            return Ok(val);
        }

        if first_ref == "!" {
            let val = self.parse_primary()?;
            return Ok(!val);
        }

        if first_ref.starts_with('-') && first_ref.len() == 2 {
            let path_val = self
                .next()
                .ok_or_else(|| format!("test: missing argument after {}", first_ref))?;
            let path_str = val_to_display_string(path_val);
            let path = self.env.resolve_path(&path_str);
            match first_ref {
                "-e" => {
                    return Ok(path.exists());
                }
                "-f" => {
                    return Ok(path.is_file());
                }
                "-d" => {
                    return Ok(path.is_dir());
                }
                "-s" => {
                    return Ok(std::fs::metadata(path)
                        .map(|m| m.len() > 0)
                        .unwrap_or(false));
                }
                "-L" | "-h" => {
                    return Ok(std::fs::symlink_metadata(path)
                        .map(|m| m.file_type().is_symlink())
                        .unwrap_or(false));
                }
                "-r" => {
                    let has_cap = self
                        .env
                        .enforce_capability("test", CapAction::ReadFile(path.to_path_buf()))
                        .is_ok();
                    let is_readable = std::fs::metadata(path).is_ok();
                    return Ok(has_cap && is_readable);
                }
                "-w" => {
                    let has_cap = self
                        .env
                        .enforce_capability("test", CapAction::WriteFile(path.to_path_buf()))
                        .is_ok();
                    let is_writable = std::fs::metadata(path)
                        .map(|m| !m.permissions().readonly())
                        .unwrap_or(false);
                    return Ok(has_cap && is_writable);
                }
                "-x" => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let is_executable = std::fs::metadata(path)
                            .map(|m| m.permissions().mode() & 0o111 != 0)
                            .unwrap_or(false);
                        return Ok(is_executable);
                    }
                    #[cfg(not(unix))]
                    {
                        return Ok(path.exists());
                    }
                }
                "-z" => {
                    return Ok(path_str.is_empty());
                }
                "-n" => {
                    return Ok(!path_str.is_empty());
                }
                _ => {}
            }
        }

        if let Some(op) = self.peek() {
            let op_str = val_to_display_string(op);
            let op_ref = op_str.as_str();
            if op_ref == "="
                || op_ref == "=="
                || op_ref == "!="
                || op_ref == "-eq"
                || op_ref == "-ne"
                || op_ref == "-lt"
                || op_ref == "-le"
                || op_ref == "-gt"
                || op_ref == "-ge"
            {
                self.next();
                let second = self
                    .next()
                    .ok_or_else(|| format!("test: missing argument after {}", op_ref))?;
                let second_str = val_to_display_string(second);
                match op_ref {
                    "=" | "==" => {
                        return Ok(first_str == second_str);
                    }
                    "!=" => {
                        return Ok(first_str != second_str);
                    }
                    "-eq" => {
                        let a = parse_int_str(&first_str)?;
                        let b = parse_int_str(&second_str)?;
                        return Ok(a == b);
                    }
                    "-ne" => {
                        let a = parse_int_str(&first_str)?;
                        let b = parse_int_str(&second_str)?;
                        return Ok(a != b);
                    }
                    "-lt" => {
                        let a = parse_int_str(&first_str)?;
                        let b = parse_int_str(&second_str)?;
                        return Ok(a < b);
                    }
                    "-le" => {
                        let a = parse_int_str(&first_str)?;
                        let b = parse_int_str(&second_str)?;
                        return Ok(a <= b);
                    }
                    "-gt" => {
                        let a = parse_int_str(&first_str)?;
                        let b = parse_int_str(&second_str)?;
                        return Ok(a > b);
                    }
                    "-ge" => {
                        let a = parse_int_str(&first_str)?;
                        let b = parse_int_str(&second_str)?;
                        return Ok(a >= b);
                    }
                    _ => unreachable!(),
                }
            }
        }

        Ok(!first_str.is_empty())
    }
}

fn parse_int_str(s: &str) -> Result<i64, String> {
    s.parse::<i64>()
        .map_err(|_| format!("test: integer expression expected: '{}'", s))
}

/// A predicate answers through its status. Its Bool value is output only when
/// something consumes it — a substitution or a later pipeline stage — so
/// `test -f f && echo yes` prints `yes`, not `true` and `yes`.
fn emit_predicate(env: &Env, tx: PipeSender, value: bool) {
    if env.is_captured || !env.is_last_stage {
        tokio::spawn(async move {
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::Bool(value))))
                .await;
        });
    }
}

pub static TEST: CommandSpec = CommandSpec {
    name: "test",
    aliases: &[],
    summary: "Evaluate a condition",
    description: "Evaluates the POSIX expression its arguments form: file tests such as `-f PATH` and \\
        `-d PATH`, string tests such as `-z TEXT` and `A = B`, integer comparisons such as \\
        `A -lt B`, and `!`, `-a`, `-o` and parentheses to combine them. Its status is 0 \\
        when the expression holds and 1 otherwise; with no arguments it is 1.",
    signature: Signature {
        rest: Some(Positional {
            name: "EXPRESSION",
            kind: ValueKind::Any,
            description: "A word of the expression",
            required: false,
        }),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "test -f Cargo.toml && echo found",
            explanation: "Print `found` when the file exists.",
        },
        Example {
            input: "test $n -gt 3",
            explanation: "True when `$n` exceeds 3.",
        },
    ],
    related: &["["],
    contract: Contract::NONE,
};

pub static BRACKET: CommandSpec = CommandSpec {
    name: "[",
    aliases: &[],
    summary: "Evaluate a condition, closed by ]",
    description: "The same as `test`, written with a closing `]` as its last argument.",
    signature: Signature {
        rest: Some(Positional {
            name: "EXPRESSION",
            kind: ValueKind::Any,
            description: "A word of the expression, then `]`",
            required: false,
        }),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
    examples: &[Example {
        input: "[ -d src ] && cd src",
        explanation: "Enter `src` when it is a directory.",
    }],
    related: &["test"],
    contract: Contract::NONE,
};

pub fn test_builtin(
    input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    test_words(input, args.rest().to_vec(), env, tx, span)
}

fn test_words(
    _in_rx: Option<PipeStream>,
    args: Vec<Val>,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    if args.is_empty() {
        emit_predicate(env, tx, false);
        return Err(Diagnostic::condition_false());
    }

    let mut parser = TestParser::new(&args, env);
    let res = parser.parse_or().map_err(Diagnostic::from)?;

    if parser.pos < args.len() {
        return Err(BuiltinError::UnexpectedArgument {
            cmd: "test".into(),
            arg: val_to_display_string(&args[parser.pos]),
            span,
        }
        .into());
    }

    emit_predicate(env, tx, res);

    if res {
        Ok(())
    } else {
        Err(Diagnostic::condition_false())
    }
}

pub fn bracket_builtin(
    input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let args = args.rest().to_vec();
    if args.last().is_none_or(|a| val_to_display_string(a) != "]") {
        return Err(Diagnostic::for_code(
            ErrorCode::InvalidArgument,
            "[: expected ']' to close bracket test",
        )
        .maybe_with_span(span));
    }
    let len = args.len();
    let inner_args: Vec<Val> = args.into_iter().take(len - 1).collect();
    test_words(input, inner_args, env, tx, span)
}

pub static PRINTF: CommandSpec = CommandSpec {
    name: "printf",
    aliases: &[],
    summary: "Print formatted text",
    description: "Prints FORMAT, replacing each conversion (`%s`, `%d`, `%x`, `%f`, `%b` and \
        the rest POSIX defines) with the next ARGUMENT and reusing FORMAT while arguments \
        remain. It ends no line it is not told to. An argument a numeric conversion cannot \
        read is reported after the output and fails the command.",
    signature: Signature {
        positionals: &[Positional {
            name: "FORMAT",
            kind: ValueKind::Text,
            description: "The text and conversions to print",
            required: true,
        }],
        rest: Some(Positional {
            name: "ARGUMENT",
            kind: ValueKind::Text,
            description: "A value for the next conversion",
            required: false,
        }),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "printf '%s has %d files\\n' src 42",
            explanation: "Print `src has 42 files`.",
        },
        Example {
            input: "printf '%-10s|\\n' a b",
            explanation: "Two left-aligned columns, one per line.",
        },
    ],
    related: &["echo"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

/// The shared printf, whose output is bytes.
pub fn printf_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let args: Vec<String> = args.operands().iter().map(val_to_display_string).collect();
    let result = fshell_core::printf::printf(&args[0], &args[1..]);
    let env = env.clone();
    tokio::spawn(async move {
        let _ = tx.send(PipelinePayload::Bytes(result.output.into())).await;
        for diagnostic in result.diagnostics {
            let diag = env.record_command_failure(
                Diagnostic::command(ErrorCode::InvalidArgument, diagnostic)
                    .with_status(fshell_core::diagnostic::ExitStatus::new(1)),
            );
            let _ = tx.send(PipelinePayload::diagnostic(diag)).await;
        }
    });
    Ok(())
}

const IGNORED: Signature = Signature {
    rest: Some(Positional {
        name: "ARGUMENT",
        kind: ValueKind::Any,
        description: "Ignored",
        required: false,
    }),
    options: OptionSyntax::Verbatim,
    ..Signature::NONE
};

pub static TRUE: CommandSpec = CommandSpec {
    name: "true",
    aliases: &[],
    summary: "Succeed",
    description: "Does nothing and succeeds, whatever its arguments.",
    signature: IGNORED,
    examples: &[Example {
        input: "while true { sleep 1 }",
        explanation: "Loop until interrupted.",
    }],
    related: &["false"],
    contract: Contract::NONE,
};

pub static FALSE: CommandSpec = CommandSpec {
    name: "false",
    aliases: &[],
    summary: "Fail",
    description: "Does nothing and fails with status 1, whatever its arguments.",
    signature: IGNORED,
    examples: &[],
    related: &["true"],
    contract: Contract::NONE,
};

pub fn true_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    emit_predicate(env, tx, true);
    Ok(())
}

pub fn false_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    emit_predicate(env, tx, false);
    Err(Diagnostic::condition_false())
}

/// A `sleep` duration: a non-negative number of seconds, or of the unit its
/// suffix names (`ms`, `s`, `m`, `h`).
fn parse_duration(s: &str) -> Result<std::time::Duration, Diagnostic> {
    let s = s.trim();
    let (number, scale) = [("ms", 0.001), ("s", 1.0), ("m", 60.0), ("h", 3600.0)]
        .into_iter()
        .find_map(|(suffix, scale)| s.strip_suffix(suffix).map(|number| (number, scale)))
        .unwrap_or((s, 1.0));
    number
        .parse::<f64>()
        .ok()
        .and_then(|value| std::time::Duration::try_from_secs_f64(value * scale).ok())
        .ok_or_else(|| format!("sleep: invalid duration '{s}'").into())
}

fn seconds(val: &Val) -> Option<Val> {
    parse_duration(&val_to_display_string(val))
        .ok()
        .map(|duration| Val::Float(duration.as_secs_f64()))
}

pub static SLEEP: CommandSpec = CommandSpec {
    name: "sleep",
    aliases: &[],
    summary: "Wait for a duration",
    description: "Waits for DURATION, a non-negative number of seconds or of the \
        unit its suffix names (`ms`, `s`, `m`, `h`). An interrupt ends the wait \
        and fails the command.",
    signature: Signature {
        positionals: &[Positional {
            name: "DURATION",
            kind: ValueKind::Custom {
                expected: "a duration such as 2, 0.5, 50ms or 1m",
                convert: seconds,
            },
            description: "",
            required: true,
        }],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "sleep 250ms",
        explanation: "Wait a quarter of a second.",
    }],
    related: &[],
    contract: Contract {
        shadows: Some(Shadowing::NONE),
        ..Contract::NONE
    },
};

pub fn sleep_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    _tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let seconds = match args.operand("DURATION") {
        Some(Val::Float(seconds)) => *seconds,
        _ => 0.0,
    };
    let duration = std::time::Duration::from_secs_f64(seconds);

    let start = std::time::Instant::now();
    while start.elapsed() < duration {
        if env
            .job_control
            .sigint_pending
            .load(std::sync::atomic::Ordering::Acquire)
        {
            env.job_control
                .sigint_pending
                .store(false, std::sync::atomic::Ordering::SeqCst);
            return Err("sleep: interrupted".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

pub static LINT: CommandSpec = CommandSpec {
    name: "lint",
    aliases: &[],
    summary: "Check shell source without running it",
    description: "Checks a file, or source text when the argument names no file, and \
        reports what would not run as written as advisory diagnostics. Nothing \
        is executed. A policy entry for a lint code decides whether its \
        diagnostic is shown, silenced or treated as a failure.",
    signature: Signature {
        positionals: &[Positional {
            name: "SOURCE",
            kind: ValueKind::Text,
            description: "A file path, or source text when it names no file",
            required: true,
        }],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "lint script.fsh",
        explanation: "Report what in script.fsh would not run as written.",
    }],
    related: &[],
    contract: Contract::NONE,
};

pub async fn lint_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let spelled = args
        .operand("SOURCE")
        .map(Val::to_text)
        .ok_or_else(|| Diagnostic::missing_argument("lint", "SOURCE", span.clone()))?;
    let path = env.resolve_path(&spelled);
    let (source, origin) = if path.is_file() {
        let source = std::fs::read_to_string(&path).map_err(|error| {
            Diagnostic::for_code(
                ErrorCode::IoError,
                format!("lint: cannot read {spelled}: {error}"),
            )
            .maybe_with_span(span.clone())
        })?;
        (source, path.to_string_lossy().into_owned())
    } else {
        (spelled, "<argument>".to_string())
    };
    let diagnostics = fshell_core::linter::lint(&source, &origin);
    if diagnostics.is_empty() {
        let _ = tx
            .send(PipelinePayload::Data(Arc::new(Val::String(
                "No issues found".to_string(),
            ))))
            .await;
        return Ok(());
    }
    for diagnostic in diagnostics {
        let payload = PipelinePayload::diagnostic(diagnostic.clone());
        env.record_stage_failure(diagnostic);
        let _ = tx.send(payload).await;
    }
    Ok(())
}

fn spec_display_short(spec: &fshell_core::ColorSpec) -> String {
    match spec {
        fshell_core::ColorSpec::Named(n) => n.clone(),
        fshell_core::ColorSpec::Hex(h) => format!("#{}", h),
        fshell_core::ColorSpec::Conditional { ok, err } => format!("{}|{}", ok, err),
    }
}

fn prompt_segment_attributes(seg: &fshell_core::SegmentConfig) -> String {
    let mut attrs: Vec<String> = vec![];
    if seg.bold {
        attrs.push("bold".to_string());
    }
    if seg.italic {
        attrs.push("italic".to_string());
    }
    if seg.shorten {
        attrs.push("shorten".to_string());
    }
    if seg.hide_on_success {
        attrs.push("hide_on_success".to_string());
    }
    if seg.hide_when_clean {
        attrs.push("hide_when_clean".to_string());
    }
    if seg.hide_under_ms > 0 {
        attrs.push(format!("hide_under_ms={}", seg.hide_under_ms));
    }
    if seg.show_only_in_repo {
        attrs.push("repo_only".to_string());
    }
    if attrs.is_empty() {
        String::new()
    } else {
        format!(" [{}]", attrs.join(","))
    }
}

const SIDE: Positional = Positional {
    name: "SIDE",
    kind: ValueKind::Choice(&[
        Choice {
            value: "left",
            aliases: &["l"],
            description: "The left prompt",
        },
        Choice {
            value: "right",
            aliases: &["r"],
            description: "The right prompt",
        },
    ]),
    description: "Which prompt, left by default",
    required: false,
};

const fn prompt_subcommand(
    name: &'static str,
    summary: &'static str,
    positionals: &'static [Positional],
) -> CommandSpec {
    CommandSpec {
        name,
        aliases: &[],
        summary,
        description: "",
        signature: Signature {
            positionals,
            ..Signature::NONE
        },
        examples: &[],
        related: &[],
        contract: Contract::NONE,
    }
}

fn segment_type(value: &Val) -> Option<Val> {
    match value {
        Val::String(name) => fshell_core::SegmentType::from_name(name)
            .map(|segment| Val::String(segment.name().to_string())),
        _ => None,
    }
}

const PROMPT_RELOAD: CommandSpec = CommandSpec {
    description: "Reads `prompt.toml` again and replaces the session's segments with it, \
        discarding `prompt add`, `prompt remove` and `prompt reset` edits that were never saved.",
    ..prompt_subcommand("reload", "Read prompt.toml again", &[])
};

pub static PROMPT: CommandSpec = CommandSpec {
    name: "prompt",
    aliases: &[],
    summary: "Arrange the segments of the prompt",
    description: "The prompt is a row of segments on the left and another on the \
        right: the directory, git branch, exit status, duration and so on, each \
        with its colours and style. Without a subcommand `prompt` opens the \
        interactive customizer. Changes last for the session; the customizer \
        saves to `prompt.toml` in the configuration directory, which `reload` \
        reads back.",
    signature: Signature {
        subcommands: &[
            prompt_subcommand("tui", "Open the interactive customizer", &[]),
            prompt_subcommand("show", "The segments of each side, with their style", &[]),
            prompt_subcommand("list", "Each segment's type, colours and emphasis", &[]),
            prompt_subcommand("export", "The configuration as TOML", &[]),
            prompt_subcommand(
                "add",
                "Append a segment",
                &[
                    Positional {
                        name: "TYPE",
                        kind: ValueKind::Custom {
                            expected: "a segment type such as pwd, git_branch or exit_code",
                            convert: segment_type,
                        },
                        description: "The segment to add",
                        required: true,
                    },
                    SIDE,
                ],
            ),
            prompt_subcommand(
                "remove",
                "Remove a segment",
                &[
                    Positional {
                        name: "SEGMENT",
                        kind: ValueKind::Text,
                        description: "Its position, from 1, or its type",
                        required: true,
                    },
                    SIDE,
                ],
            ),
            prompt_subcommand("reset", "Restore the default segments", &[]),
            PROMPT_RELOAD,
        ],
        subcommand_optional: true,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "prompt add time right",
            explanation: "Show the time on the right.",
        },
        Example {
            input: "prompt remove git_status",
            explanation: "Drop the git status from the left.",
        },
    ],
    related: &["theme", "config"],
    contract: Contract::NONE,
};

pub fn prompt_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let sub = args.subcommand();
    let operand = |name| sub.and_then(|sub| sub.operand(name)).map(Val::to_text);
    let side = operand("SIDE").unwrap_or_else(|| "left".to_string());

    match sub.map(|sub| sub.spec().name) {
        None | Some("tui") => {
            env.request_prompt_customizer();
            let msg = "Opening prompt customizer...".to_string();
            tokio::spawn(async move {
                let _ = tx
                    .send(PipelinePayload::Data(Arc::new(Val::String(msg))))
                    .await;
            });
            Ok(())
        }
        Some("list") => {
            let config = env.prompt_config.read();
            let mut lines = vec!["Left segments:".to_string()];
            for (i, seg) in config.left.iter().enumerate() {
                lines.push(format!(
                    "  {}. type={} fg={:?} bg={:?} bold={} italic={}",
                    i + 1,
                    seg.r#type.name(),
                    seg.fg,
                    seg.bg,
                    seg.bold,
                    seg.italic,
                ));
            }
            lines.push("".to_string());
            lines.push("Right segments:".to_string());
            for (i, seg) in config.right.iter().enumerate() {
                lines.push(format!(
                    "  {}. type={} fg={:?} bg={:?} bold={} italic={}",
                    i + 1,
                    seg.r#type.name(),
                    seg.fg,
                    seg.bg,
                    seg.bold,
                    seg.italic,
                ));
            }
            let result = lines.join("\n");
            tokio::spawn(async move {
                let _ = tx
                    .send(PipelinePayload::Data(Arc::new(Val::String(result))))
                    .await;
            });
            Ok(())
        }
        Some("export") => {
            let config = env.prompt_config.read();
            let toml = toml_edit::ser::to_string_pretty(&*config)
                .map_err(|e| format!("serialization error: {}", e))?;
            tokio::spawn(async move {
                let _ = tx
                    .send(PipelinePayload::Data(Arc::new(Val::String(toml))))
                    .await;
            });
            Ok(())
        }
        Some("show") => {
            let config = env.prompt_config.read();
            let mut lines = vec![format!("Separator: {:?}", config.separator_style)];
            if let Some(ref p) = config.preset {
                lines.push(format!("Preset: {}", p));
            }
            for (side, segments) in [
                ("Left", config.left.as_slice()),
                ("Right", config.right.as_slice()),
            ] {
                lines.push("".to_string());
                lines.push(format!("{side}:"));
                if segments.is_empty() {
                    lines.push("  (empty)".to_string());
                }
                for (i, seg) in segments.iter().enumerate() {
                    let fg = seg
                        .fg
                        .as_ref()
                        .map(spec_display_short)
                        .unwrap_or_else(|| "-".into());
                    let bg = seg
                        .bg
                        .as_ref()
                        .map(spec_display_short)
                        .unwrap_or_else(|| "-".into());
                    lines.push(format!(
                        "  {}. {} fg={} bg={}{}",
                        i + 1,
                        seg.r#type.display_name(),
                        fg,
                        bg,
                        prompt_segment_attributes(seg),
                    ));
                }
            }
            let result = lines.join("\n");
            tokio::spawn(async move {
                let _ = tx
                    .send(PipelinePayload::Data(Arc::new(Val::String(result))))
                    .await;
            });
            Ok(())
        }
        Some("add") => {
            let type_name = operand("TYPE").unwrap_or_default();
            let st = fshell_core::SegmentType::from_name(&type_name)
                .ok_or_else(|| Diagnostic::invalid_argument("prompt add", &type_name, span))?;

            let mut config = env.prompt_config.write();
            let new_seg = fshell_core::SegmentConfig::new(st, None, false);
            match side.as_str() {
                "right" => config.right.push(new_seg),
                _ => config.left.push(new_seg),
            }
            let msg = format!("Added {} to {} side", type_name, side);
            tokio::spawn(async move {
                let _ = tx
                    .send(PipelinePayload::Data(Arc::new(Val::String(msg))))
                    .await;
            });
            Ok(())
        }
        Some("remove") => {
            let target = operand("SEGMENT").unwrap_or_default();
            let target = target.as_str();

            let mut config = env.prompt_config.write();
            let segs = match side.as_str() {
                "right" => &mut config.right,
                _ => &mut config.left,
            };

            if let Ok(idx) = target.parse::<usize>() {
                if idx == 0 || idx > segs.len() {
                    return Err(Diagnostic::for_code(
                        ErrorCode::InvalidArgument,
                        format!(
                            "prompt remove: index {} out of range (1-{})",
                            idx,
                            segs.len()
                        ),
                    )
                    .with_help("Check the segment index with 'prompt show'")
                    .maybe_with_span(span));
                }
                let removed = segs.remove(idx - 1);
                let msg = format!(
                    "Removed {} (index {}) from {} side",
                    removed.r#type.display_name(),
                    idx,
                    side
                );
                tokio::spawn(async move {
                    let _ = tx
                        .send(PipelinePayload::Data(Arc::new(Val::String(msg))))
                        .await;
                });
                return Ok(());
            }

            let pos = segs.iter().position(|s| s.r#type.name() == target);
            match pos {
                Some(i) => {
                    let removed = segs.remove(i);
                    let msg = format!(
                        "Removed {} from {} side",
                        removed.r#type.display_name(),
                        side
                    );
                    tokio::spawn(async move {
                        let _ = tx
                            .send(PipelinePayload::Data(Arc::new(Val::String(msg))))
                            .await;
                    });
                    Ok(())
                }
                None => Err(Diagnostic::for_code(
                    ErrorCode::NotFound,
                    format!(
                        "prompt remove: no segment named '{}' found on {} side",
                        target, side
                    ),
                )
                .with_help("Run 'prompt show' to list available segments")
                .maybe_with_span(span)),
            }
        }
        Some("reset") => {
            let mut config = env.prompt_config.write();
            *config = fshell_core::PromptConfig::default();
            let msg = "Prompt config reset to defaults".to_string();
            tokio::spawn(async move {
                let _ = tx
                    .send(PipelinePayload::Data(Arc::new(Val::String(msg))))
                    .await;
            });
            Ok(())
        }
        Some("reload") => {
            let config = fshell_engine::prompt_layout::load()
                .map_err(|e| Diagnostic::for_code(ErrorCode::ConfigurationError, e.to_string()))?;
            *env.prompt_config.write() = config;
            let msg = "Prompt config reloaded from disk".to_string();
            tokio::spawn(async move {
                let _ = tx
                    .send(PipelinePayload::Data(Arc::new(Val::String(msg))))
                    .await;
            });
            Ok(())
        }
        Some(other) => Err(format!("prompt: `{other}` is declared but not handled").into()),
    }
}

/// The command to run and its arguments, for the commands that run another.
pub(crate) const COMMAND_LINE: (Positional, Positional) = (
    Positional {
        name: "COMMAND",
        kind: ValueKind::Text,
        description: "",
        required: true,
    },
    Positional {
        name: "ARGUMENT",
        kind: ValueKind::Any,
        description: "",
        required: false,
    },
);

pub static EXEC: CommandSpec = CommandSpec {
    name: "exec",
    aliases: &[],
    summary: "Replace the shell with a command",
    description: "Runs COMMAND in place of the shell, which therefore ends with the \
        command's status and runs nothing after it. In a pipeline or a capture the \
        command runs as that stage instead, and the shell continues. Without a \
        command `exec` does nothing.",
    signature: Signature {
        positionals: &[Positional {
            required: false,
            ..COMMAND_LINE.0
        }],
        rest: Some(COMMAND_LINE.1),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[Example {
        input: "exec zsh",
        explanation: "Leave fsh for zsh in the same terminal.",
    }],
    related: &["command"],
    contract: Contract::NONE,
};

pub async fn exec_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let Some(command) = args.operand("COMMAND") else {
        return Ok(());
    };
    // An in-process interpreter cannot replace its own process image: doing so
    // would abandon the evaluator, the runtime and any enclosing subshell. The
    // observable contract is still that the current shell leaves with the
    // command's status and never runs the rest of the script. Express it as an
    // exit request, but only when this is a standalone command; in a pipeline
    // or a capture the stage is conceptually a subshell, so the parent keeps
    // running exactly as it does in a shell.
    let standalone =
        in_rx.is_none() && env.is_last_stage && !env.is_captured && env.pipeline_job.is_none();
    let cmd_name = command.to_text();
    let cmd_args: Vec<Val> = args.rest().to_vec();
    if standalone && let Some(handler) = env.get_exec_handler() {
        // The handler replaces this process; it returns only when the command
        // cannot run. A non-interactive shell then leaves with the status POSIX
        // assigns, and an interactive one reports the failure and continues.
        let Err(error) = handler(&cmd_name, cmd_args, &env, span) else {
            return Ok(());
        };
        if !env.options.read().interactive {
            *env.job_control.exit_request.lock() =
                Some(fshell_engine::job_control::ExitRequest::Code(
                    fshell_engine::exec_failure_status(&error),
                ));
        }
        return Err(error);
    }
    if let Some(handler) = env.get_async_fallback_handler() {
        handler(&cmd_name, cmd_args, in_rx, env.clone(), tx, false, span).await?;
    } else if let Some(handler) = env.get_fallback_handler() {
        let handler_env = env.clone();
        tokio::task::spawn_blocking(move || {
            handler(&cmd_name, cmd_args, in_rx, &handler_env, tx, false, span)
        })
        .await
        .map_err(|error| {
            Diagnostic::for_code(
                fshell_core::diagnostic::ErrorCode::CommandFailed,
                format!("exec fallback failed: {error}"),
            )
        })??;
    } else {
        return Err("exec: no fallback handler available".into());
    }
    if standalone {
        *env.job_control.exit_request.lock() =
            Some(fshell_engine::job_control::ExitRequest::StageStatus);
    }
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;

    #[test]
    fn test_find_workspace_root() {
        let root = find_workspace_root();
        assert!(root.is_some(), "Should find the cargo workspace root");
        let root_path = root.unwrap();
        assert!(
            root_path.join("Cargo.toml").exists(),
            "Workspace root should contain Cargo.toml"
        );
        assert!(
            root_path.join("crates").exists(),
            "Workspace root should contain crates directory"
        );
    }
}
