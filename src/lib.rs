// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Val;
use fshell_engine::Flow;
use fshell_engine::command::Invocation;
use fshell_engine::profiler::{ProfilerCategory, ProfilerState};
use fshell_engine::trace::{SpanOutcome, TraceMode, TraceSink};
use std::sync::Arc;

mod cli;
use cli::Cli;

/// `--explain CODE`: describe a code and leave.
///
/// It reads no configuration, sources no file and runs no script: the answer
/// must not depend on the shell state the question was asked from.
fn explain_code(cli: &Cli, spelling: &str) -> i32 {
    use fshell_core::diagnostic::{Code, Diagnostic, RETIRED};
    let settings = fshell_render::RenderSettings {
        format: cli
            .error_format
            .unwrap_or(fshell_render::RenderFormat::Explain),
        color: if cli.no_color {
            fshell_render::ColorChoice::Never
        } else {
            fshell_render::ColorChoice::Auto
        },
        ascii: cli.ascii,
    };
    let spelling = spelling.trim();
    let text = match spelling.parse::<Code>() {
        Ok(code) => fshell_render::Sink::new(fshell_render::Destination::Stdout, settings)
            .render(&Diagnostic::engine(code, code.default_description()), &())
            .unwrap_or_default(),
        Err(_) => match RETIRED.iter().find(|retired| retired.id == spelling) {
            Some(retired) => fshell_render::Sink::new(fshell_render::Destination::Stdout, settings)
                .render_retired(retired)
                .unwrap_or_default(),
            None => {
                let diagnostic = Diagnostic::for_code(
                    fshell_core::diagnostic::ErrorCode::InvalidArgument,
                    format!("unknown error code '{spelling}'"),
                )
                .with_help("Pass a code from `explain --list`; retired codes are listed too.");
                let rendered =
                    fshell_render::Sink::new(fshell_render::Destination::Stderr, settings)
                        .render(&diagnostic, &())
                        .unwrap_or_default();
                eprintln!("{rendered}");
                return 2;
            }
        },
    };
    println!("{text}");
    0
}

/// Apply the CLI's error-rendering and suggestion flags to shell options.
/// Shared by the `-c` path and the script/REPL path.
fn apply_cli_render_options(env: &fshell_engine::Env, cli: &Cli) {
    let mut opts = env.options.write();
    if let Some(format) = cli.error_format {
        opts.error_format = format;
    }
    if cli.no_color {
        opts.error_color = fshell_render::ColorChoice::Never;
    }
    if cli.ascii {
        opts.ascii = true;
    }
    if cli.no_dym {
        opts.did_you_mean = false;
    }
    if let Some(mode) = cli.suggestion_mode {
        opts.suggestion_mode = mode;
    }
    if cli.posix {
        opts.interp_mode = fshell_engine::frontend::InterpMode::Posix;
    } else if cli.native {
        opts.interp_mode = fshell_engine::frontend::InterpMode::Native;
    }
}

/// `-i`: mark the session interactive so startup-file resolution and the
/// interactive-only diagnostics behave as they do at a prompt. The terminal
/// UI still requires a TTY; this only sets the shell's own notion of mode.
fn apply_interactive_flag(env: &fshell_engine::Env, cli: &Cli) {
    if cli.interactive {
        env.options.write().interactive = true;
    }
}

/// `-s`: enforce capabilities strictly, holding only the grants the user
/// saved with "grant always".
fn apply_strict_mode(env: &fshell_engine::Env, cli: &Cli) {
    if cli.strict {
        env.caps.caps.write().enter_strict_mode();
    }
}

fn trace_span(
    trace: &Arc<TraceSink>,
    name: &str,
    mode: TraceMode,
) -> Option<fshell_engine::trace::TraceSpan> {
    trace.span(trace.root_context(), name, mode, serde_json::Map::new())
}

fn finish_span(span: &mut Option<fshell_engine::trace::TraceSpan>, outcome: SpanOutcome) {
    if let Some(span) = span.take() {
        span.finish(outcome);
    }
}

fn exit_with_trace(trace: &Arc<TraceSink>, code: i32, mode: TraceMode, outcome: SpanOutcome) -> ! {
    fshell_history::end_invocation(None);
    TraceSink::exit_process(trace, trace.root_context(), mode, code, outcome)
}

pub async fn run() {
    run_with_trace(TraceSink::from_env()).await;
}

pub async fn run_with_trace(trace: Arc<TraceSink>) {
    // Multicall detection: if invoked as a utility name (e.g. `ls` via symlink
    // to the `fshell` binary), run in utility mode instead of the REPL.
    let raw_program_name = std::env::args_os()
        .next()
        .and_then(|p| {
            std::path::Path::new(&p)
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "fsh".to_string());

    let is_login_argv0 = raw_program_name.starts_with('-');
    let program_name = if is_login_argv0 {
        raw_program_name
            .strip_prefix('-')
            .unwrap_or(&raw_program_name)
            .to_string()
    } else {
        raw_program_name.clone()
    };

    if program_name != "fsh" && program_name != "fshell" {
        let args = utility_arguments(&program_name, std::env::args_os().skip(1));
        // Run utility logic within the existing tokio runtime (avoid creating
        // a nested runtime, which panics).  `run_utility_inner` returns the
        // exit code — exit the process immediately.
        let mut route = trace_span(&trace, "cli.utility_route", TraceMode::Utility);
        if let Some(span) = route.take() {
            span.finish(SpanOutcome::Ok);
        }
        let exit_code = run_utility_inner(&program_name, &args, trace.clone()).await;
        exit_with_trace(&trace, exit_code, TraceMode::Utility, SpanOutcome::Exit);
    }

    let mut cli_parse = trace_span(&trace, "cli.parse", TraceMode::Startup);
    let cli = match Cli::parse(std::env::args_os().skip(1)) {
        Ok(cli) => cli,
        Err(cli::Exit::Print(text)) => {
            print!("{text}");
            exit_with_trace(&trace, 0, TraceMode::Startup, SpanOutcome::Exit);
        }
        Err(cli::Exit::Usage(message)) => {
            eprintln!("{message}");
            exit_with_trace(&trace, 2, TraceMode::Startup, SpanOutcome::Exit);
        }
    };
    finish_span(&mut cli_parse, SpanOutcome::Ok);
    if let Some(code) = cli.explain.as_deref() {
        let status = explain_code(&cli, code);
        exit_with_trace(&trace, status, TraceMode::Startup, SpanOutcome::Exit);
    }
    let is_login = fshell_engine::login::detect_login(&raw_program_name, cli.login);

    // Command mode: lightweight startup — skip handoff, strict, reactive, etc.
    if let Some(cmd) = &cli.command {
        if cmd.trim().is_empty() {
            exit_with_trace(&trace, 0, TraceMode::Command, SpanOutcome::Exit);
        }

        let boot_profiler = Arc::new(fshell_core::RwLock::new(ProfilerState::new(true)));
        {
            let _g = ProfilerState::guard(&boot_profiler, "core init", ProfilerCategory::Init);
            let mut timing = trace_span(&trace, "startup.core_init", TraceMode::Command);
            fshell_core::init();
            finish_span(&mut timing, SpanOutcome::Ok);
        }
        {
            let _g = ProfilerState::guard(&boot_profiler, "caps init", ProfilerCategory::Init);
            let mut timing = trace_span(&trace, "startup.capabilities_init", TraceMode::Command);
            fshell_capabilities::init();
            finish_span(&mut timing, SpanOutcome::Ok);
        }

        let mut timing = trace_span(&trace, "startup.env_init", TraceMode::Command);
        let env = fshell_engine::Env::for_command_with_trace(trace.clone());
        finish_span(&mut timing, SpanOutcome::Ok);

        // Merge boot profiler entries into env's profiler
        {
            let mut target = env.profiler.write();
            let mut source = boot_profiler.write();
            target.merge(&mut source);
        }

        {
            let _g = ProfilerState::guard(&env.profiler, "builtins init", ProfilerCategory::Init);
            let mut timing = trace_span(&trace, "startup.builtins_init", TraceMode::Command);
            fshell_builtins::init(&env);
            finish_span(&mut timing, SpanOutcome::Ok);
        }
        {
            let _g = ProfilerState::guard(&env.profiler, "bridge init", ProfilerCategory::Init);
            let mut timing = trace_span(&trace, "startup.bridge_init", TraceMode::Command);
            fshell_bridge::init(&env);
            finish_span(&mut timing, SpanOutcome::Ok);
        }
        // A `-c` command on a terminal gets the same interfaces a prompt does.
        fshell_repl::install_table_inspector(&env);
        init_posix_handler();
        fshell_engine::setup_signal_handlers(env.clone());
        let _g = ProfilerState::guard(&env.profiler, "populate env", ProfilerCategory::Init);
        let mut timing = trace_span(&trace, "startup.host_environment", TraceMode::Command);
        fshell_engine::populate_env_from_host(&env);
        finish_span(&mut timing, SpanOutcome::Ok);

        apply_interactive_flag(&env, &cli);
        // `fsh -l -c` (from `su -` or `ssh host cmd`) must see the login
        // environment, and `fsh -l -i -c`, which editors, tmux and direnv run
        // to read the user's environment, the interactive startup as well.
        let mut timing = trace_span(&trace, "startup.startup_files", TraceMode::Command);
        let report = fshell_engine::startup::run(
            &env,
            fshell_engine::startup::Invocation {
                login: is_login,
                interactive: cli.interactive,
            },
        )
        .await;
        finish_span(
            &mut timing,
            if report.clean() {
                SpanOutcome::Ok
            } else {
                SpanOutcome::Error
            },
        );

        apply_cli_render_options(&env, &cli);
        apply_strict_mode(&env, &cli);
        // `fsh -c command name args…`: `name` is `$0`, the rest `$1`….
        env.set_invocation_arguments(
            cli.script.as_deref().unwrap_or(&raw_program_name),
            &cli.args,
        );

        // POSIX mode: evaluate via fshell-posix engine
        if cli.posix {
            fshell_engine::frontend::trace_engine(
                "posix",
                fshell_engine::frontend::reason::EXPLICIT_POSIX,
            );
            let mut timing = trace_span(&trace, "command.posix_execute", TraceMode::Posix);
            record_invocation(&env, fshell_history::Invocation::Posix, cmd);
            fshell_engine::undo::begin_step(cmd);
            let parsed = fshell_posix::parser::parse_posix_script_named(cmd, "<command-line>")
                .unwrap_or_else(|error| {
                    env.render_posix_diagnostic(&error.diagnostic());
                    exit_with_trace(&trace, 2, TraceMode::Posix, SpanOutcome::Error);
                });
            let code = fshell_posix::eval::eval_source(
                &parsed,
                &env,
                &fshell_posix::eval::EvalConfig::default(),
            )
            .await
            .unwrap_or_else(|error| {
                env.render_posix_diagnostic(&error.diagnostic());
                exit_with_trace(&trace, 1, TraceMode::Posix, SpanOutcome::Error);
            });
            finish_span(&mut timing, SpanOutcome::Ok);
            finish_undo_step();
            fshell_history::end_invocation(Some(code as i64));
            exit_with_trace(&trace, code, TraceMode::Posix, SpanOutcome::Exit);
        }

        let mut timing = trace.command_span(
            trace.root_context(),
            "command",
            TraceMode::Command,
            serde_json::Map::new(),
        );
        let command_env = if let Some(span) = &timing {
            env.with_trace_context(span.context())
        } else {
            env.clone()
        };
        record_invocation(&env, fshell_history::Invocation::Command, cmd);
        fshell_engine::undo::begin_step(cmd);
        let (code, outcome) = match fshell_engine::run_script(cmd, &command_env).await {
            Ok(Flow::Exit(code)) => (code, SpanOutcome::Exit),
            Ok(Flow::Interrupted) => (env.exit_code() as i32, SpanOutcome::Error),
            Ok(_) => (env.exit_code() as i32, SpanOutcome::Ok),
            Err(e) => {
                env.render_diagnostic(&e);
                (1, SpanOutcome::Error)
            }
        };
        finish_span(&mut timing, outcome);
        finish_undo_step();
        fshell_history::end_invocation(Some(code as i64));
        let code = fshell_engine::run_exit_hooks(&env, code).await;
        exit_with_trace(&trace, code, TraceMode::Command, SpanOutcome::Exit);
    }

    // Full initialization for REPL and scripts
    let boot_profiler = Arc::new(fshell_core::RwLock::new(ProfilerState::new(true)));
    {
        let _g = ProfilerState::guard(&boot_profiler, "core init", ProfilerCategory::Init);
        let mut timing = trace_span(&trace, "startup.core_init", TraceMode::Startup);
        fshell_core::init();
        finish_span(&mut timing, SpanOutcome::Ok);
    }
    {
        let _g = ProfilerState::guard(&boot_profiler, "caps init", ProfilerCategory::Init);
        let mut timing = trace_span(&trace, "startup.capabilities_init", TraceMode::Startup);
        fshell_capabilities::init();
        finish_span(&mut timing, SpanOutcome::Ok);
    }

    let mut timing = trace_span(&trace, "startup.env_init", TraceMode::Startup);
    let env = fshell_engine::Env::new_with_trace(trace.clone());
    finish_span(&mut timing, SpanOutcome::Ok);

    // Merge boot profiler entries into env's profiler
    {
        let mut target = env.profiler.write();
        let mut source = boot_profiler.write();
        target.merge(&mut source);
    }

    {
        let _g = ProfilerState::guard(&env.profiler, "builtins init", ProfilerCategory::Init);
        let mut timing = trace_span(&trace, "startup.builtins_init", TraceMode::Startup);
        fshell_builtins::init(&env);
        finish_span(&mut timing, SpanOutcome::Ok);
    }
    {
        let _g = ProfilerState::guard(&env.profiler, "bridge init", ProfilerCategory::Init);
        let mut timing = trace_span(&trace, "startup.bridge_init", TraceMode::Startup);
        fshell_bridge::init(&env);
        finish_span(&mut timing, SpanOutcome::Ok);
    }
    fshell_repl::install_table_inspector(&env);
    init_posix_handler();

    if let Some(ref handoff_path) = cli.handoff {
        let path = std::path::Path::new(handoff_path);
        match fshell_engine::handoff::load_handoff(path) {
            Ok(state) => {
                restore_handoff_state(&env, state);
            }
            Err(e) => {
                eprintln!("\x1b[1;33mWarning: Handoff state incompatible — starting fresh.\x1b[0m");
                eprintln!("  {e}");
            }
        }
    }

    // A subshell process runs exactly the program its parent handed over, in
    // the parent's restored state: no login, profile or host re-population.
    if let Some(path) = &cli.child {
        let (code, mode) = run_child(std::path::Path::new(path), &env).await;
        exit_with_trace(&trace, code, mode, SpanOutcome::Exit);
    }

    apply_strict_mode(&env, &cli);

    // The REPL runs its startup files itself (`fshell_repl`), after deciding
    // on session restore; a script runs them here, before its first line.
    let env = if cli.script.is_some() {
        env.with_trace_mode(TraceMode::Script)
    } else {
        env.with_trace_mode(TraceMode::Interactive)
    };
    set_fsh_login_flag(&env, is_login);
    apply_interactive_flag(&env, &cli);
    if cli.script.is_some() {
        if is_login || cli.interactive {
            let mut timing = trace_span(&trace, "startup.startup_files", env.trace_mode);
            let report = fshell_engine::startup::run(
                &env,
                fshell_engine::startup::Invocation {
                    login: is_login,
                    interactive: cli.interactive,
                },
            )
            .await;
            finish_span(
                &mut timing,
                if report.clean() {
                    SpanOutcome::Ok
                } else {
                    SpanOutcome::Error
                },
            );
        } else if fshell_engine::login::is_interactive() {
            fshell_engine::login::bump_shlvl(&env);
        }
    }

    let mut timing = trace_span(&trace, "startup.host_environment", env.trace_mode);
    fshell_engine::populate_env_from_host(&env);
    finish_span(&mut timing, SpanOutcome::Ok);

    apply_cli_render_options(&env, &cli);

    if let Some(script_path) = &cli.script {
        env.set_invocation_arguments(script_path, &cli.args);
        let mut command_span = trace.command_span(
            trace.root_context(),
            "command",
            TraceMode::Script,
            serde_json::Map::new(),
        );
        let command_env = if let Some(span) = &command_span {
            env.with_trace_context(span.context())
        } else {
            env.clone()
        };
        let mut read_span = command_env.trace.span(
            command_env.trace_context,
            "script.read",
            TraceMode::Script,
            serde_json::Map::new(),
        );
        let script_content = std::fs::read_to_string(script_path);
        finish_span(
            &mut read_span,
            if script_content.is_ok() {
                SpanOutcome::Ok
            } else {
                SpanOutcome::Error
            },
        );
        match script_content {
            Ok(content) => {
                // POSIX file dispatch: shebang auto-detect or --posix flag
                let use_posix = cli.posix || fshell_posix::parser::is_posix_shebang(&content);
                let invocation_line = script_invocation(script_path, &cli.args);
                let invocation = if use_posix {
                    fshell_history::Invocation::Posix
                } else {
                    fshell_history::Invocation::Script
                };
                record_invocation(&command_env, invocation, &invocation_line);
                if use_posix {
                    let reason = if cli.posix {
                        fshell_engine::frontend::reason::EXPLICIT_POSIX
                    } else {
                        fshell_engine::frontend::reason::POSIX_SHEBANG
                    };
                    fshell_engine::frontend::trace_engine("posix", reason);
                    let mut timing = trace_span(&trace, "script.posix_parse", TraceMode::Posix);
                    match fshell_posix::parser::parse_posix_script_named(&content, script_path) {
                        Ok(parsed) => {
                            finish_span(&mut timing, SpanOutcome::Ok);
                            let cfg = fshell_posix::eval::EvalConfig {
                                positional: cli.args.clone(),
                                ..Default::default()
                            };
                            let mut execution =
                                trace_span(&trace, "script.posix_execute", TraceMode::Posix);
                            let code = fshell_posix::eval::eval_source(&parsed, &command_env, &cfg)
                                .await
                                .unwrap_or_else(|error| {
                                    command_env.render_posix_diagnostic(&error.diagnostic());
                                    finish_span(&mut command_span, SpanOutcome::Error);
                                    exit_with_trace(
                                        &trace,
                                        1,
                                        TraceMode::Posix,
                                        SpanOutcome::Error,
                                    );
                                });
                            finish_span(&mut execution, SpanOutcome::Ok);
                            finish_span(&mut command_span, SpanOutcome::Ok);
                            fshell_history::end_invocation(Some(code as i64));
                            exit_with_trace(&trace, code, TraceMode::Posix, SpanOutcome::Exit);
                        }
                        Err(error) => {
                            command_env.render_posix_diagnostic(&error.diagnostic());
                            finish_span(&mut timing, SpanOutcome::Error);
                            exit_with_trace(&trace, 2, TraceMode::Posix, SpanOutcome::Error);
                        }
                    }
                }
                let mut timing = trace_span(&trace, "script.execute", TraceMode::Script);
                let (code, outcome) = match fshell_engine::run_script_named(
                    &content,
                    script_path,
                    &command_env,
                )
                .await
                {
                    Ok(Flow::Exit(code)) => (code, SpanOutcome::Exit),
                    Ok(Flow::Interrupted) => (env.exit_code() as i32, SpanOutcome::Error),
                    Ok(_) => (env.exit_code() as i32, SpanOutcome::Ok),
                    Err(e) => {
                        env.render_diagnostic(&e);
                        (1, SpanOutcome::Error)
                    }
                };
                finish_span(&mut timing, outcome);
                finish_span(&mut command_span, outcome);
                fshell_history::end_invocation(Some(code as i64));
                let code = fshell_engine::run_exit_hooks(&env, code).await;
                exit_with_trace(&trace, code, TraceMode::Script, SpanOutcome::Exit);
            }
            Err(e) => {
                eprintln!("Error reading script '{}': {}", script_path, e);
                finish_span(&mut command_span, SpanOutcome::Error);
                exit_with_trace(&trace, 1, TraceMode::Script, SpanOutcome::Error);
            }
        }
    } else {
        let mut timing = trace_span(
            &trace,
            "startup.history_session_init",
            TraceMode::Interactive,
        );
        fshell_repl::init(&env);
        finish_span(&mut timing, SpanOutcome::Ok);
        fshell_repl::run_repl_with_env(env, cli.resume).await;
        let _ = fshell_terminal::ansi::enable_blinking(&mut std::io::stdout());
        let _ = fshell_terminal::disable_raw_mode();
    }
}

/// Seal the undo step of a `-c` command once it has run.
fn finish_undo_step() {
    if let Err(error) = fshell_engine::undo::finish_step() {
        eprintln!("fsh: undo journal: {error}");
    }
}

/// Record a one-shot invocation — `-c`, a script, or a POSIX program — as it
/// starts; [`fshell_history::end_invocation`] completes it once its exit status
/// is known.
fn record_invocation(
    env: &fshell_engine::Env,
    invocation: fshell_history::Invocation,
    command: &str,
) {
    fshell_history::begin_invocation(
        command.to_string(),
        invocation,
        fshell_history::Origin::from_env(env),
    );
}

/// The invocation line a script run is recorded as: its path and arguments,
/// quoted the way a shell would need them to run it again.
fn script_invocation(script: &str, args: &[String]) -> String {
    fshell_engine::pipeline::quoted_command_line(script, args)
}

fn set_fsh_login_flag(env: &fshell_engine::Env, is_login: bool) {
    env.vars
        .write()
        .insert("FSH_LOGIN".to_string(), Val::Bool(is_login));
}

fn is_handoff_process_metadata(name: &str) -> bool {
    matches!(
        name,
        "FSH_EXE"
            | "FSH_VERSION"
            | "FSH_FULL_VERSION"
            | "FSH_BUILD_DATETIME"
            | "FSH_BUILD_DATETIME_ISO"
            | "FSH_BUILD_TIMESTAMP"
            | "FSH_GIT_COMMIT"
    )
}

/// Restore the parent's state from the child handoff at `path` and run the
/// program it carries. Returns the exit status and the trace mode it ran in.
async fn run_child(path: &std::path::Path, env: &fshell_engine::Env) -> (i32, TraceMode) {
    use fshell_engine::background::{ChildPayload, read_child_handoff};
    let handoff = match read_child_handoff(path) {
        Ok(handoff) => handoff,
        Err(error) => {
            eprintln!("fsh: {error}");
            return (2, TraceMode::Posix);
        }
    };
    if let Some(step) = handoff.state.undo_step.clone() {
        fshell_engine::undo::join_step(step);
    }
    restore_handoff_state(env, handoff.state);
    match handoff.payload {
        ChildPayload::PosixProgram(program) => {
            let code = fshell_posix::child::run_child_program(&program, env)
                .await
                .unwrap_or_else(|error| {
                    env.render_posix_diagnostic(&error.diagnostic());
                    1
                });
            (code, TraceMode::Posix)
        }
        ChildPayload::NativeProgram(program) => {
            let code = match serde_json::from_str::<Vec<fshell_core::Stmt>>(&program) {
                Ok(statements) => {
                    match fshell_engine::run_statements(&statements, env, None).await {
                        Ok(Flow::Exit(code)) => code,
                        Ok(Flow::Interrupted) => env.exit_code() as i32,
                        Ok(_) => env.exit_code() as i32,
                        Err(error) => {
                            env.render_diagnostic(&error);
                            1
                        }
                    }
                }
                Err(error) => {
                    eprintln!("fsh: malformed child program: {error}");
                    2
                }
            };
            (code, TraceMode::Script)
        }
    }
}

fn restore_handoff_state(env: &fshell_engine::Env, state: fshell_engine::handoff::HandoffState) {
    {
        let mut vars = env.vars.write();
        for (k, v) in state.vars {
            // Never restore a stale build stamp from handoff — the new process's
            // exe_path/build is canonical. Handoff may be from a different binary location.
            if is_handoff_process_metadata(&k) {
                continue;
            }
            vars.insert(k, v);
        }
        vars.insert("FSH_SESSION_ID".to_string(), Val::String(state.session_id));
        vars.insert("FSH_HANDOFF".to_string(), Val::Bool(true));
        // Re-assert current exe/version so scripts see the live binary, not the handoff's
        vars.insert(
            "FSH_EXE".to_string(),
            Val::String(env.exe_path.to_string_lossy().to_string()),
        );
        vars.insert(
            "FSH_VERSION".to_string(),
            Val::String(fshell_engine::exe::version().to_string()),
        );
        vars.insert(
            "FSH_FULL_VERSION".to_string(),
            Val::String(fshell_engine::exe::full_version()),
        );
        if let Some(dt) = fshell_engine::exe::build_datetime() {
            vars.insert(
                "FSH_BUILD_DATETIME".to_string(),
                Val::String(dt.to_string()),
            );
        }
        if let Some(iso) = fshell_engine::exe::build_datetime_iso() {
            vars.insert(
                "FSH_BUILD_DATETIME_ISO".to_string(),
                Val::String(iso.to_string()),
            );
        }
        if let Some(commit) = fshell_engine::exe::git_commit() {
            vars.insert(
                "FSH_GIT_COMMIT".to_string(),
                Val::String(commit.to_string()),
            );
        }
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
    // After the options: the record snapshots the policy that classified it.
    if let Some(diagnostic) = state.last_error {
        env.restore_last_error(diagnostic);
    }
    {
        let mut hooks = env.hooks.registry.write();
        for (k, v) in state.hooks {
            hooks.insert(k, v);
        }
    }
    env.set_published_exit_code(state.last_exit_code);
    {
        let mut dur = env.prompt.last_duration.write();
        *dur = std::time::Duration::from_secs_f64(state.last_duration_secs);
    }
}

/// A utility's operands as text; an operand that is not UTF-8 ends the
/// process with a usage error rather than being altered.
pub fn utility_arguments(
    name: &str,
    args: impl Iterator<Item = std::ffi::OsString>,
) -> Vec<String> {
    let raw: Vec<std::ffi::OsString> = args.collect();
    if raw.iter().all(|arg| arg.to_str().is_some()) {
        return raw
            .into_iter()
            .filter_map(|arg| arg.into_string().ok())
            .collect();
    }
    // The in-process utility takes text; the real one takes any bytes.
    if let Some(error) = fshell_engine::multicall::exec_shadowed_utility(name, &raw) {
        eprintln!("fsh: cannot run the {name} utility: {error}");
        std::process::exit(126);
    }
    eprintln!("fsh: {name}: an argument is not valid UTF-8");
    std::process::exit(2);
}

/// Entry point for `fsh` binary (called before any tokio runtime exists).
/// Creates its own current_thread runtime and drives the utility to completion.
pub fn run_utility(name: &str, args: &[String]) -> ! {
    run_utility_with_trace(name, args, TraceSink::from_env())
}

pub fn run_utility_with_trace(name: &str, args: &[String], trace: Arc<TraceSink>) -> ! {
    // A standalone utility behaves like any Unix filter: when its reader goes
    // away (`ls | head -1`) SIGPIPE ends it quietly, rather than the Rust
    // runtime's ignored SIGPIPE turning every later write into a reported error.
    // SAFETY: restoring the default disposition before any thread is started.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let runtime_span = trace_span(&trace, "process.runtime_init", TraceMode::Utility);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build utility runtime");
    let mut runtime_span = runtime_span;
    finish_span(&mut runtime_span, SpanOutcome::Ok);

    let exit_code = runtime.block_on(run_utility_inner(name, args, trace.clone()));
    exit_with_trace(&trace, exit_code, TraceMode::Utility, SpanOutcome::Exit);
}

/// Core utility logic — runs within any existing tokio runtime.
/// Returns the exit code (caller is responsible for process::exit).
async fn run_utility_inner(name: &str, args: &[String], trace: Arc<TraceSink>) -> i32 {
    let mut route = trace_span(&trace, "utility.execute", TraceMode::Utility);
    match name {
        "ls" => {
            let result = run_ls_utility(args, trace).await;
            finish_span(&mut route, SpanOutcome::Ok);
            result
        }
        _ => {
            eprintln!("fsh: '{name}' is not available as a standalone utility");
            finish_span(&mut route, SpanOutcome::Error);
            1
        }
    }
}

async fn run_ls_utility(args: &[String], trace: Arc<TraceSink>) -> i32 {
    let mut env = fshell_engine::Env::for_command_with_trace(trace);
    env.trace_mode = TraceMode::Utility;
    env.is_last_stage = true;
    // The final, uncaptured stage renders directly to stdout in `ls_builtin`.
    // Keep the required sender alive for the duration of the call; this path
    // does not emit pipeline payloads.
    let (tx, _rx) = fshell_engine::pipe_channel(1);
    let converted: Vec<Val> = args.iter().map(|s| Val::String(s.clone())).collect();

    // Shadowing never takes an interface away: what the in-process `ls` does
    // not take is the real utility's, run with the whole command line.
    if env.spec_declines(&fshell_builtins::cmd::fs::LS, &converted, false, true) {
        let raw: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
        if let Some(error) = fshell_engine::multicall::exec_shadowed_utility("ls", &raw) {
            eprintln!("fsh: cannot run the ls utility: {error}");
            return 126;
        }
    }

    match fshell_builtins::cmd::fs::LS.parse(&converted) {
        Ok(Invocation::Run(arguments)) => {
            match fshell_builtins::ls_builtin(None, arguments, &env, tx, None) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{}", e.message());
                    1
                }
            }
        }
        Ok(Invocation::Help(spec)) => {
            print!("{}", spec.help_text_for_stdout());
            0
        }
        Err(error) => {
            eprintln!("{error}");
            2
        }
    }
}

pub fn setup_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = fshell_terminal::ansi::enable_blinking(&mut std::io::stdout());
        let _ = fshell_terminal::disable_raw_mode();
        if std::env::var("RUST_BACKTRACE").is_ok() {
            default_hook(info);
        } else {
            eprintln!("\n\x1b[1;31merror:\x1b[0m fshell encountered an internal panic:");
            if let Some(s) = info.payload().downcast_ref::<&str>() {
                eprintln!("  {}", s);
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                eprintln!("  {}", s);
            } else {
                eprintln!("  Unknown panic reason");
            }
            if let Some(location) = info.location() {
                eprintln!(
                    "  Location: {}:{}:{}",
                    location.file(),
                    location.line(),
                    location.column()
                );
            }
        }
    }));
}

fn init_posix_handler() {
    fshell_posix::install_engine_hooks();
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_engine::Env;

    /// Panics under the shell's hook when run as the child of
    /// `the_panic_hook_names_the_panic_instead_of_a_backtrace`.
    #[test]
    fn panic_hook_child() {
        if std::env::var_os("FSH_PANIC_HOOK_CHILD").is_some() {
            setup_panic_hook();
            std::panic::panic_any("panic-hook-sentinel");
        }
    }

    #[test]
    fn the_panic_hook_names_the_panic_instead_of_a_backtrace() -> std::io::Result<()> {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "tests::panic_hook_child", "--nocapture"])
            .env("FSH_PANIC_HOOK_CHILD", "1")
            .env_remove("RUST_BACKTRACE")
            .output()?;
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("fshell encountered an internal panic:\n  panic-hook-sentinel"),
            "{stderr}"
        );
        Ok(())
    }
    use fshell_core::ResourceHandle;
    use fshell_engine::handoff::HandoffState;
    use fxhash::FxHashMap;

    #[test]
    fn login_flag_records_the_supplied_invocation_mode() {
        let env = Env::for_command();

        set_fsh_login_flag(&env, false);
        assert_eq!(env.vars.read().get("FSH_LOGIN"), Some(&Val::Bool(false)));

        set_fsh_login_flag(&env, true);
        assert_eq!(env.vars.read().get("FSH_LOGIN"), Some(&Val::Bool(true)));
    }

    #[test]
    fn handoff_metadata_filter_matches_only_process_owned_variables() {
        for name in [
            "FSH_EXE",
            "FSH_VERSION",
            "FSH_FULL_VERSION",
            "FSH_BUILD_DATETIME",
            "FSH_BUILD_DATETIME_ISO",
            "FSH_BUILD_TIMESTAMP",
            "FSH_GIT_COMMIT",
        ] {
            assert!(is_handoff_process_metadata(name), "{name}");
        }
        for name in ["FSH_LOGIN", "FSH_SESSION_ID", "USER_DEFINED"] {
            assert!(!is_handoff_process_metadata(name), "{name}");
        }
    }

    #[test]
    fn handoff_restore_preserves_user_state_and_replaces_stale_build_metadata() {
        let env = Env::for_command();
        let cwd = env.cwd().to_string_lossy().into_owned();
        let stale_metadata = [
            "FSH_EXE",
            "FSH_VERSION",
            "FSH_FULL_VERSION",
            "FSH_BUILD_DATETIME",
            "FSH_BUILD_DATETIME_ISO",
            "FSH_BUILD_TIMESTAMP",
            "FSH_GIT_COMMIT",
        ];

        let mut vars = FxHashMap::default();
        vars.insert("RESTORED_USER_VALUE".to_string(), Val::Int(42));
        vars.insert("FSH_SESSION_ID".to_string(), Val::String("stale".into()));
        vars.insert("FSH_HANDOFF".to_string(), Val::Bool(false));
        for name in stale_metadata {
            vars.insert(name.to_string(), Val::String("stale".into()));
        }

        let mut fns = FxHashMap::default();
        fns.insert("restored_fn".to_string(), Default::default());
        let mut reactive_pipelines = FxHashMap::default();
        reactive_pipelines.insert("restored_pipe".to_string(), "source".to_string());
        let mut hooks = FxHashMap::default();
        hooks.insert("precmd".to_string(), vec!["restored_hook".to_string()]);
        let options = fshell_engine::ShellOptions {
            error_format: fshell_render::RenderFormat::Compact,
            error_color: fshell_render::ColorChoice::Never,
            ..Default::default()
        };
        let mut caps = fshell_capabilities::CapsRegistry::sealed([ResourceHandle::ReadDir(
            std::path::PathBuf::from("/work"),
        )]);
        caps.deny(ResourceHandle::ReadFile(std::path::PathBuf::from(
            "/work/secret",
        )));

        restore_handoff_state(
            &env,
            HandoffState {
                vars,
                fns,
                caps: caps.clone(),
                reactive_pipelines,
                session_id: "current-session".to_string(),
                cwd: cwd.clone(),
                options,
                hooks,
                last_exit_code: 37,
                last_duration_secs: 0.25,
                undo_step: None,
                last_error: None,
            },
        );

        let vars = env.vars.read();
        assert_eq!(vars.get("RESTORED_USER_VALUE"), Some(&Val::Int(42)));
        assert_eq!(
            vars.get("FSH_SESSION_ID"),
            Some(&Val::String("current-session".to_string()))
        );
        assert_eq!(vars.get("FSH_HANDOFF"), Some(&Val::Bool(true)));
        assert_eq!(
            vars.get("FSH_EXE"),
            Some(&Val::String(env.exe_path.to_string_lossy().into_owned()))
        );
        assert_eq!(
            vars.get("FSH_VERSION"),
            Some(&Val::String(fshell_engine::exe::version().to_string()))
        );
        assert_eq!(
            vars.get("FSH_FULL_VERSION"),
            Some(&Val::String(fshell_engine::exe::full_version()))
        );
        for name in stale_metadata {
            assert_ne!(vars.get(name), Some(&Val::String("stale".into())), "{name}");
        }
        drop(vars);

        assert!(env.fns.read().contains_key("restored_fn"));
        {
            let restored = env.caps.caps.read();
            assert_eq!(*restored, caps, "the whole capability policy travels");
            assert!(
                !restored.check_read_file(std::path::Path::new("/work/secret")),
                "the deny list travels"
            );
            assert!(restored.sealed && restored.strict_mode);
        }
        assert!(env.is_strict_mode());
        assert!(env.reactive.pipelines.read().contains_key("restored_pipe"));
        assert_eq!(env.cwd().to_string_lossy(), cwd);
        assert_eq!(
            env.options.read().error_format,
            fshell_render::RenderFormat::Compact
        );
        assert_eq!(
            env.options.read().error_color,
            fshell_render::ColorChoice::Never
        );
        assert_eq!(
            env.hooks.registry.read().get("precmd"),
            Some(&vec!["restored_hook".to_string()])
        );
        assert_eq!(env.exit_code(), 37);
        assert_eq!(*env.prompt.last_exit_code.read(), 37);
        assert_eq!(
            *env.prompt.last_duration.read(),
            std::time::Duration::from_secs_f64(0.25)
        );
    }
}
