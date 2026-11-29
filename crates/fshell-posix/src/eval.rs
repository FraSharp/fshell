// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

// `async_recursion` marks each boxed-future function `#[must_use]`, and the
// returned future already is; the duplicate is generated, not written here.
#![allow(clippy::double_must_use)]

use brush_parser::ast::*;
use fshell_core::Val;
use fshell_engine::descriptors::{self, ChildDescriptors, Descriptor};
use fshell_engine::{EngineError, Env};
use std::sync::Arc;

use crate::expand::{
    ExpansionConfig, expand_assignment_word, expand_word, expand_word_as_pattern, pattern_matches,
};
use crate::parser::ParsedScript;
use crate::redirect::Redirected;

/// How the POSIX evaluator was invoked.
#[derive(Debug, Clone)]
pub struct EvalConfig {
    /// Positional parameters for $1, $2, ... / $@ / $#
    pub positional: Vec<String>,
    /// Whether this evaluation context honours errexit (POSIX: it does not while
    /// evaluating a condition). The *setting* is read live from the env, so
    /// `set -e` inside a script takes effect.
    pub errexit: bool,
    /// How many loops enclose this command in the current function body:
    /// the most `break` and `continue` can leave.
    pub loops: usize,
}

impl Default for EvalConfig {
    fn default() -> Self {
        Self {
            positional: Vec::new(),
            // Honoured by default. The *setting* lives in the shell options and is
            // read live, so this flag only ever suppresses errexit in the contexts
            // POSIX exempts (a condition, a `!` pipeline).
            errexit: true,
            loops: 0,
        }
    }
}

/// Control-flow for POSIX evaluation.
#[derive(Debug)]
pub enum PosixExit {
    Code(i32),
    Return(i32),
    Break,
    Continue,
}

/// Evaluate a parsed POSIX script against env.
pub async fn eval_source(
    parsed: &ParsedScript,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<i32, EngineError> {
    // An empty config inherits the caller's live arguments; a function call,
    // unlike this invocation API, always installs a scope even with no args.
    let _positional_scope =
        (!cfg.positional.is_empty()).then(|| crate::positional::Scope::new(env, &cfg.positional));

    let result = eval_program(parsed, env, cfg).await;

    // EXIT handlers are still part of this script's argument scope. The guard
    // restores the caller only after termination handling finishes.
    match result {
        Ok(code) | Err(PosixError::Exit(code)) | Err(PosixError::Return(code)) => {
            env.set_exit_code(code as i64);
        }
        Err(PosixError::Engine(e)) => {
            // A hard error still leaves the shell, so the EXIT handler still runs
            // and observes failure rather than the last successful command.
            env.set_exit_code(1);
            fshell_engine::traps::run_exit(env, 1).await;
            return Err(e);
        }
        Err(PosixError::Break(_)) | Err(PosixError::Continue(_)) => env.set_exit_code(0),
        Err(PosixError::Interrupted) => env.set_exit_code(130),
        Err(PosixError::Redirection(message)) => {
            report(env, &message).await;
            env.set_exit_code(1);
        }
    };

    // Evaluating a whole script is the point at which the shell it ran in is
    // leaving it, so this is where `trap … EXIT` fires — for every way out,
    // including `exit` and a hard error.
    let code = fshell_engine::traps::run_exit(env, env.exit_code() as i32).await;
    env.set_exit_code(i64::from(code));
    Ok(code)
}

/// Evaluate a parsed POSIX script and optionally capture its stdout bytes.
///
/// Without capture the script runs against the caller's descriptor table, so
/// `exec 3>log` outlives it. With capture it runs as a substitution does: on a
/// private copy of the table whose fd 1 feeds the capture, drained concurrently
/// so output larger than the channel cannot deadlock, and kept even when the
/// script leaves through exit/return/break/continue.
pub async fn eval_source_stream(
    parsed: &ParsedScript,
    env: &Env,
    cfg: &EvalConfig,
    capture_stdout: bool,
) -> Result<(i32, Option<Vec<u8>>), EngineError> {
    if !capture_stdout {
        return eval_source_to_stream(parsed, env, cfg)
            .await
            .map(|code| (code, None));
    }
    let (read_end, write_end) = descriptors::pipe().map_err(|error| EngineError::IoError {
        message: format!("cannot capture output: {error}"),
        span: None,
    })?;
    let mut table = env.descriptors.read().clone();
    table.set(1, Descriptor::File(std::sync::Arc::new(write_end)));
    let mut capture_env = env.with_descriptors(table);
    // The capture stands in for a subshell: `exec` inside it must not replace
    // the process whose stdout it is draining.
    capture_env.is_captured = true;
    let run = async move {
        // Dropping the environment closes the shell's write end; the drain
        // ends once every child holding a copy has closed it too.
        let result = eval_source_to_stream(parsed, &capture_env, cfg).await;
        drop(capture_env);
        result
    };
    let drain = descriptors::read_to_end(read_end);
    let (result, captured) = tokio::join!(run, drain);
    let captured = captured.map_err(|error| EngineError::IoError {
        message: format!("cannot capture output: {error}"),
        span: None,
    })?;
    result.map(|code| (code, Some(captured)))
}

async fn eval_source_to_stream(
    parsed: &ParsedScript,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<i32, EngineError> {
    let _positional_scope =
        (!cfg.positional.is_empty()).then(|| crate::positional::Scope::new(env, &cfg.positional));
    let mut last_code = 0;

    let mut commands = crate::alias::Commands::new(parsed);
    while let Some(complete) = commands.next_command(env)? {
        if check_cancelled(env).is_err() {
            env.set_exit_code(130);
            return Err(EngineError::Interrupted { span: None });
        }
        match eval_compound_list(&complete, env, cfg).await {
            Ok(code) => {
                last_code = code;
                if code == 130 || env.pipeline_cancelled() {
                    let _ = check_cancelled(env);
                    env.set_exit_code(130);
                    return Err(EngineError::Interrupted { span: None });
                }
            }
            Err(PosixError::Exit(c)) | Err(PosixError::Return(c)) => {
                last_code = c;
                break;
            }
            Err(PosixError::Break(_)) | Err(PosixError::Continue(_)) => {
                break;
            }
            Err(PosixError::Interrupted) => {
                env.set_exit_code(130);
                return Err(EngineError::Interrupted { span: None });
            }
            Err(PosixError::Redirection(message)) => {
                report(env, &message).await;
                last_code = 1;
                break;
            }
            Err(PosixError::Engine(err)) => return Err(err),
        }
    }

    env.set_exit_code(last_code as i64);
    Ok(last_code)
}

/// Evaluate a parsed POSIX script and capture its stdout bytes (used for command substitution).
pub async fn eval_source_capture(parsed: &ParsedScript, env: &Env) -> Result<Vec<u8>, EngineError> {
    let (_, out) = eval_source_stream(parsed, env, &EvalConfig::default(), true).await?;
    Ok(out.unwrap_or_default())
}

#[derive(Debug)]
pub(crate) enum PosixError {
    Engine(EngineError),
    Exit(i32),
    Return(i32),
    /// `break n`: the number of enclosing loops still to leave.
    Break(usize),
    /// `continue n`: the loops to leave before the one that continues.
    Continue(usize),
    Interrupted,
    /// A redirection could not be established; the command's status is 1.
    Redirection(String),
}

impl From<EngineError> for PosixError {
    fn from(e: EngineError) -> Self {
        PosixError::Engine(e)
    }
}

impl std::fmt::Display for PosixError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PosixError::Engine(e) => write!(f, "{e}"),
            PosixError::Exit(c) => write!(f, "exit {c}"),
            PosixError::Return(c) => write!(f, "return {c}"),
            PosixError::Break(n) => write!(f, "break {n}"),
            PosixError::Continue(n) => write!(f, "continue {n}"),
            PosixError::Interrupted => write!(f, "interrupted"),
            PosixError::Redirection(message) => f.write_str(message),
        }
    }
}

pub(crate) fn check_cancelled(env: &Env) -> Result<(), PosixError> {
    if env.pipeline_cancelled() {
        env.job_control
            .sigint_pending
            .store(false, std::sync::atomic::Ordering::SeqCst);
        Err(PosixError::Interrupted)
    } else {
        Ok(())
    }
}

async fn eval_program(
    parsed: &ParsedScript,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<i32, PosixError> {
    let mut last_code = 0;
    let mut commands = crate::alias::Commands::new(parsed);
    while let Some(complete) = commands.next_command(env)? {
        last_code = eval_compound_list(&complete, env, cfg).await?;
    }
    Ok(last_code)
}

/// `set -n`: a non-interactive shell reads the rest of its input without
/// executing it.
fn skips_execution(env: &Env) -> bool {
    let options = env.options.read();
    options.noexec && !options.interactive
}

async fn eval_compound_list(
    list: &CompoundList,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<i32, PosixError> {
    let mut last = 0;
    for item in &list.0 {
        if skips_execution(env) {
            break;
        }
        check_cancelled(env)?;
        run_pending_traps(env).await?;
        // `cmd &` — run the and-or list in a child process and continue.
        if matches!(item.1, SeparatorOperator::Async) {
            let payload = crate::child::and_or_payload(&item.0, env, cfg)?;
            fshell_engine::background::spawn_background(&payload, &item.0.to_string(), env)?;
            last = 0;
            continue;
        }
        last = eval_and_or_list(&item.0, env, cfg).await?;
        if last == 130 || env.pipeline_cancelled() {
            check_cancelled(env)?;
            return Err(PosixError::Interrupted);
        }
    }
    Ok(last)
}

async fn eval_and_or_list(
    list: &AndOrList,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<i32, PosixError> {
    // POSIX 2.8.1 exempts every command of an and-or list except its last one —
    // and every `!`-negated pipeline — from errexit: those commands are being
    // asked a question, so their failure is information, not a reason to leave.
    // The exemption applies *inside* them too: a function or group that fails is
    // not how the shell decides to exit.
    let element_cfg = |is_last: bool, bang: bool| EvalConfig {
        errexit: cfg.errexit && is_last && !bang,
        ..cfg.clone()
    };
    let first_cfg = element_cfg(list.additional.is_empty(), list.first.bang);
    let mut code = eval_pipeline(&list.first, env, &first_cfg).await?;
    if code == 130 || env.pipeline_cancelled() {
        check_cancelled(env)?;
        return Err(PosixError::Interrupted);
    }
    // Which element the final status belongs to, so errexit can tell a failure the
    // shell must act on from one it is allowed to ignore.
    let mut evaluated_index = 0usize;
    for (index, and_or) in list.additional.iter().enumerate() {
        check_cancelled(env)?;
        let (run, next) = match and_or {
            AndOr::And(next) => (code == 0, next),
            AndOr::Or(next) => (code != 0, next),
        };
        if run {
            let is_last = index + 1 == list.additional.len();
            let next_cfg = element_cfg(is_last, next.bang);
            code = eval_pipeline(next, env, &next_cfg).await?;
            evaluated_index = index + 1;
            if code == 130 || env.pipeline_cancelled() {
                check_cancelled(env)?;
                return Err(PosixError::Interrupted);
            }
        }
    }
    // POSIX exempts every command of an and-or list except the last one, so the
    // shell leaves only on a failure the *final* element ran into: `false && true`
    // carries on, `true && false` does not. A `!`-negated pipeline is a question
    // rather than a command, so it never triggers errexit either. The setting is
    // read live, because `set -e` inside the script is what turns it on;
    // `cfg.errexit` says whether *this* context honours it at all.
    if cfg.errexit
        && env.options.read().errexit
        && code != 0
        && evaluated_index == list.additional.len()
    {
        let negated = if evaluated_index == 0 {
            list.first.bang
        } else {
            match &list.additional[evaluated_index - 1] {
                AndOr::And(pipeline) | AndOr::Or(pipeline) => pipeline.bang,
            }
        };
        if !negated {
            env.set_exit_code(code as i64);
            return Err(PosixError::Exit(code));
        }
    }
    Ok(code)
}

/// Run the actions of trapped signals received since the last command; one
/// that runs `exit` leaves the shell.
async fn run_pending_traps(env: &Env) -> Result<(), PosixError> {
    if !fshell_engine::traps::pending() {
        return Ok(());
    }
    match fshell_engine::traps::run_pending(env).await {
        Ok(None) => Ok(()),
        Ok(Some(code)) => {
            env.set_exit_code(i64::from(code));
            Err(PosixError::Exit(code))
        }
        Err(diagnostic) => Err(PosixError::Engine(EngineError::Generic {
            message: diagnostic.message().to_string(),
            span: None,
        })),
    }
}

/// Run a trap action written for this engine, reporting whether it ran
/// `exit`.
pub async fn run_trap_action(
    source: String,
    env: Env,
) -> Result<fshell_engine::traps::Outcome, fshell_core::Diagnostic> {
    use fshell_engine::traps::Outcome;
    let parsed = crate::parser::parse_posix_script_named(&source, "<trap>")
        .map_err(|error| error.diagnostic())?;
    match eval_program(&parsed, &env, &EvalConfig::default()).await {
        Ok(code) => Ok(Outcome::Finished(code)),
        Err(PosixError::Exit(code)) => Ok(Outcome::Exit(code)),
        Err(PosixError::Return(code)) => Ok(Outcome::Finished(code)),
        Err(PosixError::Break(_) | PosixError::Continue(_)) => Ok(Outcome::Finished(0)),
        Err(PosixError::Interrupted) => Ok(Outcome::Finished(130)),
        Err(PosixError::Redirection(message)) => {
            report(&env, &message).await;
            Ok(Outcome::Finished(1))
        }
        Err(PosixError::Engine(error)) => Err(error.diagnostic()),
    }
}

/// Write a diagnostic through the environment's standard error, wherever a
/// redirection currently points it, as the configured format writes it.
async fn report_diagnostic(env: &Env, diagnostic: &fshell_core::Diagnostic) {
    if let Some(text) = env.posix_descriptor_text(diagnostic) {
        report(env, &text).await;
    }
}

/// Write a diagnostic line to the environment's standard error, wherever it
/// currently points. A closed or broken stderr loses the message, as it would
/// in any shell.
pub(crate) async fn report(env: &Env, message: &str) {
    if let Some(stderr) = env.descriptor(2) {
        let mut line = message.to_string();
        line.push('\n');
        let _ = descriptors::write_all(&stderr, line.as_bytes()).await;
    }
}

/// Write a builtin's output to standard output. Failing to write is the
/// builtin's failure (status 1), reported on stderr like any shell does —
/// except a reader that went away: a process would die of SIGPIPE, so the
/// shell (or the subshell this runs in) leaves with that status, silently.
async fn emit(env: &Env, builtin: &str, text: &str) -> Result<i32, PosixError> {
    emit_bytes(env, builtin, text.as_bytes()).await
}

/// [`emit`] for output that is bytes rather than text.
async fn emit_bytes(env: &Env, builtin: &str, bytes: &[u8]) -> Result<i32, PosixError> {
    if bytes.is_empty() {
        return Ok(0);
    }
    let result = match env.descriptor(1) {
        Some(stdout) => descriptors::write_all(&stdout, bytes).await,
        None => Err(std::io::Error::from_raw_os_error(libc::EBADF)),
    };
    match result {
        Ok(()) => Ok(0),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
            Err(PosixError::Exit(128 + libc::SIGPIPE))
        }
        Err(error) => {
            report(
                env,
                &format!(
                    "{builtin}: write error: {}",
                    fshell_core::diagnostic::os_message(&error)
                ),
            )
            .await;
            Ok(1)
        }
    }
}

/// A redirection failed: the command does not run and its status is 1.
///
/// A redirection error on a special built-in is fatal to a non-interactive
/// shell (POSIX 2.8.1): `exec > /dev/tty` that cannot open the terminal must
/// not leave the script running with the redirection silently missing.
async fn redirection_failed(
    env: &Env,
    cfg: &EvalConfig,
    command: Option<&str>,
    error: PosixError,
) -> Result<i32, PosixError> {
    let PosixError::Redirection(message) = error else {
        return Err(error);
    };
    report(env, &message).await;
    env.set_exit_code(1);
    if !env.options.read().interactive
        && command.is_some_and(|name| {
            crate::posix_builtins::type_cmd::is_special_builtin(name)
                && get_posix_function(env, name).is_none()
        })
    {
        return Err(PosixError::Exit(1));
    }
    if cfg.errexit && env.options.read().errexit {
        return Err(PosixError::Exit(1));
    }
    Ok(1)
}

/// The status a special built-in returns after a utility error.
///
/// POSIX 2.8.1: such an error makes a non-interactive shell exit, with that
/// status. `fatal` is false for a regular built-in, and for a special one run
/// through `command`, which drops its special properties.
fn utility_status(env: &Env, fatal: bool, status: i32) -> Result<i32, PosixError> {
    if fatal && !env.options.read().interactive {
        Err(PosixError::Exit(status))
    } else {
        Ok(status)
    }
}

/// Report a utility error of a special built-in and return its status.
async fn utility_error(
    env: &Env,
    fatal: bool,
    message: &str,
    status: i32,
) -> Result<i32, PosixError> {
    report(env, message).await;
    utility_status(env, fatal, status)
}

async fn eval_pipeline(
    pipeline: &Pipeline,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<i32, PosixError> {
    let mut statuses: Vec<i32> = Vec::new();
    let mut code = match pipeline.seq.as_slice() {
        [] => 0,
        [single] => {
            let code = eval_command(single, env, cfg).await?;
            statuses.push(code);
            code
        }
        stages => {
            // Every stage is a subshell running concurrently; adjacent stages are
            // joined by a pipe, exactly as in any shell, so external stages
            // exchange bytes directly and builtins share the same ends.
            let mut handles = Vec::with_capacity(stages.len());
            let mut upstream = None;
            for (index, stage) in stages.iter().enumerate() {
                let stage_env = crate::bridge::fork_env_for_subshell(env);
                {
                    let mut table = stage_env.descriptors.write();
                    if let Some(read_end) = upstream.take() {
                        table.set(0, Descriptor::File(std::sync::Arc::new(read_end)));
                    }
                    if index + 1 < stages.len() {
                        let (read_end, write_end) = descriptors::pipe().map_err(|error| {
                            PosixError::Engine(EngineError::IoError {
                                message: format!("cannot create pipe: {error}"),
                                span: None,
                            })
                        })?;
                        table.set(1, Descriptor::File(std::sync::Arc::new(write_end)));
                        upstream = Some(read_end);
                    }
                }
                let stage = stage.clone();
                let stage_cfg = cfg.clone();
                handles.push(tokio::spawn(async move {
                    let result = eval_command(&stage, &stage_env, &stage_cfg).await;
                    subshell_status(&stage_env, result).await
                }));
            }
            let mut last = 0;
            let mut rightmost_failure = None;
            for handle in handles {
                let stage_code = handle.await.map_err(|e| {
                    PosixError::Engine(EngineError::Generic {
                        message: format!("pipeline stage failed: {e}"),
                        span: None,
                    })
                })??;
                if stage_code != 0 {
                    rightmost_failure = Some(stage_code);
                }
                statuses.push(stage_code);
                last = stage_code;
            }
            match rightmost_failure {
                Some(failure) if env.options.read().pipefail => failure,
                _ => last,
            }
        }
    };
    env.vars.write().insert(
        "PIPESTATUS".to_string(),
        Val::List(
            statuses
                .into_iter()
                .map(|status| Val::Int(status as i64))
                .collect(),
        ),
    );
    if pipeline.bang {
        code = if code == 0 { 1 } else { 0 };
    }
    env.set_exit_code(code as i64);
    Ok(code)
}

/// The status a subshell leaves with. Its `exit`, `return`, `break` and
/// `continue` end only the subshell, and a hard error is reported and ends it
/// with status 1; an interrupt still propagates.
async fn subshell_status(env: &Env, result: Result<i32, PosixError>) -> Result<i32, PosixError> {
    match result {
        Ok(code) | Err(PosixError::Exit(code)) | Err(PosixError::Return(code)) => Ok(code),
        Err(PosixError::Break(_)) | Err(PosixError::Continue(_)) => Ok(0),
        Err(PosixError::Interrupted) => Err(PosixError::Interrupted),
        Err(PosixError::Redirection(message)) => {
            report(env, &message).await;
            Ok(1)
        }
        Err(PosixError::Engine(error)) => {
            report(env, &error.to_string()).await;
            Ok(1)
        }
    }
}

fn redirect_items(list: &Option<RedirectList>) -> Vec<&IoRedirect> {
    list.iter().flat_map(|l| l.0.iter()).collect()
}

/// A boxed, explicitly `Send` evaluation future.
type EvalFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<i32, PosixError>> + Send + 'a>>;

/// Every recursive path through the evaluator — compound bodies, function
/// calls, `eval`/`.` — reaches a command through here, and pipeline stages and
/// function bodies run on `tokio::spawn`. Naming this future's type (boxed and
/// `Send`) gives the recursion a finite size and lets the compiler prove the
/// spawned futures `Send` without inferring through the cycle.
fn eval_command<'a>(cmd: &'a Command, env: &'a Env, cfg: &'a EvalConfig) -> EvalFuture<'a> {
    Box::pin(eval_command_inner(cmd, env, cfg))
}

async fn eval_command_inner(cmd: &Command, env: &Env, cfg: &EvalConfig) -> Result<i32, PosixError> {
    match cmd {
        Command::Simple(simple) => eval_simple_command(simple, env, cfg).await,
        Command::Compound(compound, redirects) => {
            let _redirected =
                match Redirected::apply(env, &redirect_items(redirects), &cfg.positional) {
                    Ok(applied) => applied,
                    Err(error) => return redirection_failed(env, cfg, None, error).await,
                };
            eval_compound_command(compound, env, cfg).await
        }
        Command::Function(func_def) => {
            register_posix_function(env, &func_def.fname.value, func_def.body.clone());
            Ok(0)
        }
        Command::ExtendedTest(expr_cmd, redirects) => {
            let _redirected =
                match Redirected::apply(env, &redirect_items(redirects), &cfg.positional) {
                    Ok(applied) => applied,
                    Err(error) => return redirection_failed(env, cfg, None, error).await,
                };
            match eval_extended_test(&expr_cmd.expr, env) {
                Ok(result) => Ok(if result { 0 } else { 1 }),
                Err(ExtendedTestError::Arithmetic(message)) => {
                    report(env, &format!("[[: {message}")).await;
                    Ok(1)
                }
                Err(ExtendedTestError::Other(error)) => Err(error),
            }
        }
    }
}

fn test_operand(word: &brush_parser::ast::Word, env: &Env) -> Result<String, PosixError> {
    crate::expand::expand_assignment_word(&word.value, env, &[]).map_err(PosixError::Engine)
}

fn test_pattern(word: &brush_parser::ast::Word, env: &Env) -> Result<String, PosixError> {
    Ok(expand_word_as_pattern(&word.value, env, &[])?)
}

/// Why a `[[ ]]` expression has no truth value.
enum ExtendedTestError {
    /// An operand of an arithmetic comparison is not an expression. Only the
    /// `[[ ]]` command fails, with status 1, and the shell carries on.
    Arithmetic(String),
    Other(PosixError),
}

impl From<PosixError> for ExtendedTestError {
    fn from(error: PosixError) -> Self {
        Self::Other(error)
    }
}

impl From<EngineError> for ExtendedTestError {
    fn from(error: EngineError) -> Self {
        Self::Other(error.into())
    }
}

/// An operand of `-eq`, `-lt` and the like inside `[[ ]]`, which is an
/// arithmetic expression: a name stands for its value, resolved the same way
/// when that is itself an expression, and an unset or empty one for 0.
fn arithmetic_operand(text: &str, env: &Env) -> Result<i64, ExtendedTestError> {
    if text.trim().is_empty() {
        return Ok(0);
    }
    crate::arithmetic::eval_arithmetic_expr(text, env)
        .map_err(|message| ExtendedTestError::Arithmetic(format!("{}: {message}", text.trim())))
}

fn eval_extended_test(expr: &ExtendedTestExpr, env: &Env) -> Result<bool, ExtendedTestError> {
    match expr {
        ExtendedTestExpr::And(a, b) => {
            Ok(eval_extended_test(a, env)? && eval_extended_test(b, env)?)
        }
        ExtendedTestExpr::Or(a, b) => {
            Ok(eval_extended_test(a, env)? || eval_extended_test(b, env)?)
        }
        ExtendedTestExpr::Not(inner) => Ok(!eval_extended_test(inner, env)?),
        ExtendedTestExpr::Parenthesized(inner) => eval_extended_test(inner, env),
        ExtendedTestExpr::UnaryTest(op, word) => {
            let val = test_operand(word, env)?;
            Ok(eval_unary_extended(op, &val, env))
        }
        ExtendedTestExpr::BinaryTest(op, left, right) => {
            use brush_parser::ast::BinaryPredicate;
            let lv = test_operand(left, env)?;
            let rv = match op {
                BinaryPredicate::StringExactlyMatchesPattern
                | BinaryPredicate::StringDoesNotExactlyMatchPattern => test_pattern(right, env)?,
                _ => test_operand(right, env)?,
            };
            eval_binary_extended(op, &lv, &rv, env)
        }
    }
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn file_type_is(path: &std::path::Path, kind: libc::mode_t) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.mode() & libc::S_IFMT as u32 == kind as u32)
        .unwrap_or(false)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn mode_is(path: &std::path::Path, bit: libc::mode_t) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.mode() & bit as u32 != 0)
        .unwrap_or(false)
}

fn eval_unary_extended(op: &brush_parser::ast::UnaryPredicate, val: &str, env: &Env) -> bool {
    let path = || env.resolve_path(val);
    match op {
        brush_parser::ast::UnaryPredicate::StringHasZeroLength => val.is_empty(),
        brush_parser::ast::UnaryPredicate::StringHasNonZeroLength => !val.is_empty(),
        brush_parser::ast::UnaryPredicate::FileExists => path().exists(),
        brush_parser::ast::UnaryPredicate::FileExistsAndIsRegularFile => path().is_file(),
        brush_parser::ast::UnaryPredicate::FileExistsAndIsDir => path().is_dir(),
        brush_parser::ast::UnaryPredicate::FileExistsAndIsReadable => {
            path_access(&path(), libc::R_OK)
        }
        brush_parser::ast::UnaryPredicate::FileExistsAndIsWritable => {
            path_access(&path(), libc::W_OK)
        }
        brush_parser::ast::UnaryPredicate::FileExistsAndIsExecutable => {
            #[cfg(unix)]
            {
                std::fs::metadata(path())
                    .map(|m| {
                        use std::os::unix::fs::PermissionsExt;
                        m.permissions().mode() & 0o111 != 0
                    })
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                false
            }
        }
        brush_parser::ast::UnaryPredicate::FileExistsAndIsSymlink => path().is_symlink(),
        brush_parser::ast::UnaryPredicate::FileExistsAndIsNotZeroLength => {
            std::fs::metadata(path())
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        }
        brush_parser::ast::UnaryPredicate::FileExistsAndIsFifo => {
            file_type_is(&path(), libc::S_IFIFO)
        }
        brush_parser::ast::UnaryPredicate::FileExistsAndIsSocket => {
            file_type_is(&path(), libc::S_IFSOCK)
        }
        brush_parser::ast::UnaryPredicate::FileExistsAndIsBlockSpecialFile => {
            file_type_is(&path(), libc::S_IFBLK)
        }
        brush_parser::ast::UnaryPredicate::FileExistsAndIsCharSpecialFile => {
            file_type_is(&path(), libc::S_IFCHR)
        }
        brush_parser::ast::UnaryPredicate::FileExistsAndIsSetuid => mode_is(&path(), libc::S_ISUID),
        brush_parser::ast::UnaryPredicate::FileExistsAndIsSetgid => mode_is(&path(), libc::S_ISGID),
        brush_parser::ast::UnaryPredicate::FileExistsAndHasStickyBit => {
            mode_is(&path(), libc::S_ISVTX)
        }
        brush_parser::ast::UnaryPredicate::FdIsOpenTerminal => val
            .parse::<i32>()
            .is_ok_and(|fd| unsafe { libc::isatty(fd) == 1 }),
        brush_parser::ast::UnaryPredicate::ShellVariableIsSetAndAssigned => {
            crate::expand::lookup_var(env, val).is_some()
        }
        brush_parser::ast::UnaryPredicate::ShellOptionEnabled => {
            let options = env.options.read();
            match val {
                "errexit" => options.errexit,
                "nounset" => options.nounset,
                "xtrace" => options.xtrace,
                "verbose" => options.verbose,
                "noglob" => options.noglob,
                "noclobber" => options.noclobber,
                "pipefail" => options.pipefail,
                _ => false,
            }
        }
        _ => false,
    }
}

fn eval_binary_extended(
    op: &brush_parser::ast::BinaryPredicate,
    left: &str,
    right: &str,
    env: &Env,
) -> Result<bool, ExtendedTestError> {
    use brush_parser::ast::BinaryPredicate as Predicate;
    match op {
        Predicate::ArithmeticEqualTo
        | Predicate::ArithmeticNotEqualTo
        | Predicate::ArithmeticLessThan
        | Predicate::ArithmeticLessThanOrEqualTo
        | Predicate::ArithmeticGreaterThan
        | Predicate::ArithmeticGreaterThanOrEqualTo => {
            let left = arithmetic_operand(left, env)?;
            let right = arithmetic_operand(right, env)?;
            Ok(match op {
                Predicate::ArithmeticEqualTo => left == right,
                Predicate::ArithmeticNotEqualTo => left != right,
                Predicate::ArithmeticLessThan => left < right,
                Predicate::ArithmeticLessThanOrEqualTo => left <= right,
                Predicate::ArithmeticGreaterThan => left > right,
                _ => left >= right,
            })
        }
        brush_parser::ast::BinaryPredicate::StringExactlyMatchesPattern => {
            Ok(pattern_matches(right, left))
        }
        brush_parser::ast::BinaryPredicate::StringDoesNotExactlyMatchPattern => {
            Ok(!pattern_matches(right, left))
        }
        brush_parser::ast::BinaryPredicate::StringExactlyMatchesString => Ok(left == right),
        brush_parser::ast::BinaryPredicate::StringDoesNotExactlyMatchString => Ok(left != right),
        brush_parser::ast::BinaryPredicate::StringMatchesRegex
        | brush_parser::ast::BinaryPredicate::StringContainsSubstring => {
            let regex = regex::Regex::new(right).map_err(|error| {
                PosixError::Engine(EngineError::Generic {
                    message: format!("invalid regular expression: {error}"),
                    span: None,
                })
            })?;
            match regex.captures(left) {
                Some(captures) => {
                    let groups = (0..captures.len())
                        .map(|index| {
                            Val::String(
                                captures
                                    .get(index)
                                    .map(|group| group.as_str().to_string())
                                    .unwrap_or_default(),
                            )
                        })
                        .collect();
                    env.vars
                        .write()
                        .insert("BASH_REMATCH".to_string(), Val::List(groups));
                    Ok(true)
                }
                None => Ok(false),
            }
        }
        brush_parser::ast::BinaryPredicate::LeftSortsBeforeRight => Ok(left < right),
        brush_parser::ast::BinaryPredicate::LeftSortsAfterRight => Ok(left > right),
        brush_parser::ast::BinaryPredicate::LeftFileIsNewerOrExistsWhenRightDoesNot => {
            Ok(crate::posix_builtins::test_builtin::eval_file_binary(
                "-nt",
                &env.resolve_path(left),
                &env.resolve_path(right),
            ))
        }
        brush_parser::ast::BinaryPredicate::LeftFileIsOlderOrDoesNotExistWhenRightDoes => {
            Ok(crate::posix_builtins::test_builtin::eval_file_binary(
                "-ot",
                &env.resolve_path(left),
                &env.resolve_path(right),
            ))
        }
        brush_parser::ast::BinaryPredicate::FilesReferToSameDeviceAndInodeNumbers => {
            Ok(crate::posix_builtins::test_builtin::eval_file_binary(
                "-ef",
                &env.resolve_path(left),
                &env.resolve_path(right),
            ))
        }
    }
}

// Registry for POSIX functions scoped to Env (name -> compound command)
pub(crate) fn register_posix_function(env: &Env, name: &str, body: FunctionBody) {
    let mut m = env.posix_fns.write();
    m.insert(name.to_string(), Arc::new(body));
}

/// Function calls nested deeper than this fail rather than exhaust memory.
const MAX_CALL_DEPTH: usize = 10_000;

/// Every this many nested calls, the body runs as a task of its own. A task
/// is polled from the runtime, not from inside its caller's poll, so deep
/// recursion costs heap rather than native stack.
const CALLS_PER_TASK: usize = 16;

async fn run_function_body(
    body: &FunctionBody,
    fn_env: &Env,
    fn_cfg: &EvalConfig,
    caller: &Env,
    caller_cfg: &EvalConfig,
) -> Result<i32, PosixError> {
    match Redirected::apply(fn_env, &redirect_items(&body.1), &fn_cfg.positional) {
        Ok(_redirected) => eval_compound_command(&body.0, fn_env, fn_cfg).await,
        Err(error) => redirection_failed(caller, caller_cfg, None, error).await,
    }
}

/// A function's body with the redirections written after it in the
/// definition, which apply on every call.
pub fn get_posix_function(env: &Env, name: &str) -> Option<Arc<FunctionBody>> {
    let body = env.posix_fns.read().get(name).cloned()?;
    body.downcast::<FunctionBody>().ok()
}

async fn eval_compound_command(
    compound: &CompoundCommand,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<i32, PosixError> {
    // POSIX ignores `-e` while evaluating a condition: the clause is *asking*
    // whether the command succeeds, so its failure is an answer, not a reason
    // to leave.
    let cond_cfg = EvalConfig {
        errexit: false,
        ..cfg.clone()
    };
    let body_cfg = || EvalConfig {
        loops: cfg.loops + 1,
        ..cfg.clone()
    };
    match compound {
        CompoundCommand::BraceGroup(brace) => eval_compound_list(&brace.list, env, cfg).await,
        CompoundCommand::Subshell(sub) => {
            // A subshell is a real child process: it gets its own PID and
            // signals, and its `exit`/assignments cannot touch the parent.
            let payload = crate::child::list_payload(&sub.list, env, cfg)?;
            let code = run_child_shell(&payload, env, enters_job_control(env)).await?;
            env.set_exit_code(code as i64);
            Ok(code)
        }
        CompoundCommand::IfClause(if_clause) => {
            if eval_compound_list(&if_clause.condition, env, &cond_cfg).await? == 0 {
                return eval_compound_list(&if_clause.then, env, cfg).await;
            }
            for else_clause in if_clause.elses.iter().flatten() {
                match &else_clause.condition {
                    Some(cond) if eval_compound_list(cond, env, &cond_cfg).await? != 0 => {}
                    _ => return eval_compound_list(&else_clause.body, env, cfg).await,
                }
            }
            Ok(0)
        }
        CompoundCommand::ForClause(for_clause) => {
            let values: Vec<String> = if let Some(words) = &for_clause.values {
                let mut expanded = Vec::new();
                for w in words {
                    expanded.extend(expand_word(
                        &w.value,
                        env,
                        &ExpansionConfig {
                            do_glob: !env.options.read().noglob,
                            ..Default::default()
                        },
                        &cfg.positional,
                    )?);
                }
                expanded
            } else {
                crate::expand::get_effective_positional(env, &cfg.positional)
            };
            let body = body_cfg();
            let mut last = 0;
            for val in values {
                check_cancelled(env)?;
                env.set_shell_var(&for_clause.variable_name, Val::String(val));
                match eval_compound_list(&for_clause.body.list, env, &body).await {
                    Ok(code) => {
                        last = code;
                        if code == 130 || env.pipeline_cancelled() {
                            check_cancelled(env)?;
                            return Err(PosixError::Interrupted);
                        }
                    }
                    Err(PosixError::Break(1)) => break,
                    Err(PosixError::Continue(1)) => continue,
                    Err(PosixError::Break(n)) => return Err(PosixError::Break(n - 1)),
                    Err(PosixError::Continue(n)) => return Err(PosixError::Continue(n - 1)),
                    Err(e) => return Err(e),
                }
            }
            Ok(last)
        }
        CompoundCommand::WhileClause(while_clause) | CompoundCommand::UntilClause(while_clause) => {
            let is_until = matches!(compound, CompoundCommand::UntilClause(_));
            let body = body_cfg();
            let mut last = 0;
            loop {
                check_cancelled(env)?;
                let cond_code = eval_compound_list(&while_clause.0, env, &cond_cfg).await?;
                if cond_code == 130 || env.pipeline_cancelled() {
                    check_cancelled(env)?;
                    return Err(PosixError::Interrupted);
                }
                if (cond_code == 0) == is_until {
                    break;
                }
                match eval_compound_list(&while_clause.1.list, env, &body).await {
                    Ok(code) => {
                        last = code;
                        if code == 130 || env.pipeline_cancelled() {
                            check_cancelled(env)?;
                            return Err(PosixError::Interrupted);
                        }
                    }
                    Err(PosixError::Break(1)) => break,
                    Err(PosixError::Continue(1)) => continue,
                    Err(PosixError::Break(n)) => return Err(PosixError::Break(n - 1)),
                    Err(PosixError::Continue(n)) => return Err(PosixError::Continue(n - 1)),
                    Err(e) => return Err(e),
                }
            }
            Ok(last)
        }
        CompoundCommand::CaseClause(case_clause) => {
            let subject = expand_assignment_word(&case_clause.value.value, env, &cfg.positional)?;
            for item in &case_clause.cases {
                for pattern in &item.patterns {
                    let pattern = expand_word_as_pattern(&pattern.value, env, &cfg.positional)?;
                    if pattern_matches(&pattern, &subject) {
                        return match &item.cmd {
                            Some(commands) => eval_compound_list(commands, env, cfg).await,
                            None => Ok(0),
                        };
                    }
                }
            }
            Ok(0)
        }
        CompoundCommand::Arithmetic(arith) => {
            let code = eval_arithmetic_command(&arith.expr.value, env)?;
            Ok(if code != 0 { 0 } else { 1 })
        }
        CompoundCommand::ArithmeticForClause(clause) => {
            if let Some(initializer) = &clause.initializer {
                eval_arithmetic_command(&initializer.value, env)?;
            }
            let body = body_cfg();
            let mut last = 0;
            loop {
                check_cancelled(env)?;
                if let Some(condition) = &clause.condition
                    && eval_arithmetic_command(&condition.value, env)? == 0
                {
                    break;
                }
                match eval_compound_list(&clause.body.list, env, &body).await {
                    Ok(code) => {
                        last = code;
                        if code == 130 || env.pipeline_cancelled() {
                            check_cancelled(env)?;
                            return Err(PosixError::Interrupted);
                        }
                    }
                    Err(PosixError::Break(1)) => break,
                    Err(PosixError::Continue(1)) => {}
                    Err(PosixError::Break(n)) => return Err(PosixError::Break(n - 1)),
                    Err(PosixError::Continue(n)) => return Err(PosixError::Continue(n - 1)),
                    Err(error) => return Err(error),
                }
                if let Some(updater) = &clause.updater {
                    eval_arithmetic_command(&updater.value, env)?;
                }
            }
            Ok(last)
        }
        CompoundCommand::Coprocess(_) => {
            report(
                env,
                "this bash construct is not supported by the POSIX engine",
            )
            .await;
            Ok(2)
        }
    }
}

fn eval_arithmetic_command(expr: &str, env: &Env) -> Result<i64, PosixError> {
    crate::arithmetic::eval_arithmetic_expr(expr, env)
        .map_err(crate::arithmetic::to_engine_error)
        .map_err(PosixError::Engine)
}

fn declaration_suffix_start(
    command_word: Option<&str>,
    suffix: Option<&CommandSuffix>,
    env: &Env,
) -> Option<usize> {
    let mut command_name = static_command_word(command_word?)?;
    let mut cursor = 0;
    let mut suppress_function_lookup = false;
    loop {
        if matches!(
            command_name,
            "export" | "readonly" | "declare" | "typeset" | "local"
        ) {
            if !suppress_function_lookup
                && !crate::posix_builtins::type_cmd::is_special_builtin(command_name)
                && get_posix_function(env, command_name).is_some()
            {
                return None;
            }
            return Some(cursor);
        }
        if command_name != "command" {
            return None;
        }
        if !suppress_function_lookup && get_posix_function(env, "command").is_some() {
            return None;
        }

        let items = &suffix?.0;
        let mut index = cursor;
        let mut options = true;
        let mut found_target = false;
        while let Some(item) = items.get(index) {
            match item {
                CommandPrefixOrSuffixItem::IoRedirect(_) => index += 1,
                CommandPrefixOrSuffixItem::Word(word) => {
                    let value = static_command_word(&word.value)?;
                    if options && value == "--" {
                        options = false;
                        index += 1;
                        continue;
                    }
                    if options && value.starts_with('-') && value.len() > 1 {
                        if value[1..].chars().all(|flag| flag == 'p') {
                            index += 1;
                            continue;
                        }
                        return None;
                    }
                    command_name = value;
                    cursor = index + 1;
                    suppress_function_lookup = true;
                    found_target = true;
                    break;
                }
                CommandPrefixOrSuffixItem::AssignmentWord(..)
                | CommandPrefixOrSuffixItem::ProcessSubstitution(..) => return None,
            }
        }
        if !found_target {
            return None;
        }
    }
}

fn static_command_word(word: &str) -> Option<&str> {
    if let Some(literal) = word.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))
        && !literal.contains('\'')
    {
        return Some(literal);
    }
    if let Some(literal) = word.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        && !literal
            .chars()
            .any(|character| matches!(character, '"' | '$' | '`' | '\\'))
    {
        return Some(literal);
    }
    if word.chars().any(|character| {
        matches!(
            character,
            '\'' | '"' | '$' | '`' | '\\' | '*' | '?' | '[' | ']'
        )
    }) {
        return None;
    }
    Some(word)
}

/// Split `name[index]` into its storage name and index expression.
fn split_array_element(target: &str) -> Option<(String, &str)> {
    let open = target.find('[')?;
    if !target.ends_with(']') {
        return None;
    }
    let name = target[..open].to_string();
    if name.is_empty() {
        return None;
    }
    Some((name, &target[open + 1..target.len() - 1]))
}

/// Decode the escape sequences `echo -e` understands.
fn decode_echo_escapes(text: &str) -> (String, bool) {
    let mut output = String::new();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match chars.next() {
            Some('a') => output.push('\x07'),
            Some('b') => output.push('\x08'),
            Some('c') => return (output, true),
            Some('e') => output.push('\x1b'),
            Some('f') => output.push('\x0c'),
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some('t') => output.push('\t'),
            Some('v') => output.push('\x0b'),
            Some('\\') => output.push('\\'),
            Some('0') => {
                let mut digits = String::new();
                while digits.len() < 3
                    && chars
                        .peek()
                        .is_some_and(|digit| ('0'..='7').contains(digit))
                {
                    if let Some(digit) = chars.next() {
                        digits.push(digit);
                    }
                }
                if let Ok(byte) = u8::from_str_radix(&digits, 8) {
                    output.push(byte as char);
                }
            }
            Some('x') => {
                let mut digits = String::new();
                while digits.len() < 2
                    && chars.peek().is_some_and(|digit| digit.is_ascii_hexdigit())
                {
                    if let Some(digit) = chars.next() {
                        digits.push(digit);
                    }
                }
                if let Ok(byte) = u8::from_str_radix(&digits, 16) {
                    output.push(byte as char);
                }
            }
            Some(other) => {
                output.push('\\');
                output.push(other);
            }
            None => output.push('\\'),
        }
    }
    (output, false)
}

/// Quote one value so the declaration parser can read it back as one word.
/// `set -x`: write a simple command, after expansion, to standard error,
/// preceded by the expansion of `$PS4` (`+ ` when unset).
async fn trace_command(
    env: &Env,
    assignments: &[(String, String)],
    args: &[String],
    positional: &[String],
) {
    let ps4 = match crate::expand::lookup_var(env, "PS4") {
        Some(value) => expand_assignment_word(&value.to_text(), env, positional)
            .unwrap_or_else(|_| value.to_text()),
        None => "+ ".to_string(),
    };
    let words = assignments
        .iter()
        .map(|(name, value)| format!("{name}={}", trace_word(value)))
        .chain(args.iter().map(|arg| trace_word(arg)))
        .collect::<Vec<_>>();
    report(env, &format!("{ps4}{}", words.join(" "))).await;
}

/// A traced word, quoted only when it would not read back as itself.
fn trace_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '/' | ',' | ':' | '@' | '%' | '+' | '=')
        });
    if plain {
        word.to_string()
    } else {
        quote_shell_word(word)
    }
}

fn quote_shell_word(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    let mut quoted = String::from("'");
    for character in value.chars() {
        if character == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(character);
        }
    }
    quoted.push('\'');
    quoted
}

/// Split a declaration's parenthesized array body into words.
fn split_shell_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut started = false;
    for character in input.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            started = true;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            } else if character == '\\' && active == '"' {
                escaped = true;
            } else {
                current.push(character);
            }
            started = true;
            continue;
        }
        match character {
            '\\' => {
                escaped = true;
                started = true;
            }
            '\'' | '"' => {
                quote = Some(character);
                started = true;
            }
            character if character.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            character => {
                current.push(character);
                started = true;
            }
        }
    }
    if started || !current.is_empty() {
        words.push(current);
    }
    words
}

/// Build a value from a declaration operand's source text.
fn parse_declared_value(
    raw: &str,
    integer: bool,
    env: &Env,
    positional: &[String],
) -> Result<Val, fshell_engine::EngineError> {
    if raw.starts_with('(') && raw.ends_with(')') {
        let body = &raw[1..raw.len() - 1];
        let words = split_shell_words(body);
        let associative = words
            .iter()
            .any(|word| word.starts_with('[') && word.contains("]="));
        if associative {
            let mut map = fshell_core::FxIndexMap::default();
            for word in words {
                let Some(rest) = word.strip_prefix('[') else {
                    continue;
                };
                let Some((key, value)) = rest.split_once("]=") else {
                    continue;
                };
                map.insert(ustr::ustr(key), Val::String(value.to_string()));
            }
            return Ok(Val::Map(map));
        }
        return Ok(Val::List(words.into_iter().map(Val::String).collect()));
    }
    if integer {
        let value = crate::expand::eval_arithmetic(raw, env, positional)?;
        return Ok(Val::Int(value.parse().unwrap_or(0)));
    }
    Ok(Val::String(raw.to_string()))
}

/// The attributes a printed declaration reports, and that determine the flags
/// the shell would need to recreate the variable.
#[derive(Clone, Copy, Default)]
struct Declaration {
    readonly: bool,
    exported: bool,
}

/// Single-quote `text` for re-input, the way POSIX specifies for `export -p`
/// and `readonly -p`.
fn shell_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Render one variable as the statement that declares it again: values are
/// quoted for re-input and the flags carry the variable's current attributes.
fn declaration_text(command: &str, name: &str, value: &Val, attributes: Declaration) -> String {
    fn flags(command: &str, attributes: Declaration, array: Option<char>) -> String {
        let mut flags = match command {
            "readonly" => String::from("readonly"),
            "export" => String::from("export"),
            _ => String::from("declare"),
        };
        if command != "readonly" && command != "export" {
            if attributes.readonly {
                flags.push_str(" -r");
            }
            if attributes.exported {
                flags.push_str(" -x");
            }
            if !attributes.readonly && !attributes.exported {
                flags.push_str(" --");
            }
        }
        if let Some(kind) = array {
            flags.push_str(&format!(" -{kind}"));
        }
        flags
    }

    match value {
        Val::List(items) => {
            let body = items
                .iter()
                .enumerate()
                .map(|(index, item)| format!("[{index}]={}", shell_quoted(&item.to_text())))
                .collect::<Vec<_>>()
                .join(" ");
            format!("{} {name}=({body})", flags(command, attributes, Some('a')))
        }
        Val::Map(map) => {
            let body = map
                .iter()
                .map(|(key, value)| format!("[{key}]={}", shell_quoted(&value.to_text())))
                .collect::<Vec<_>>()
                .join(" ");
            format!("{} {name}=({body})", flags(command, attributes, Some('A')))
        }
        other => format!(
            "{} {name}={}",
            flags(command, attributes, None),
            shell_quoted(&other.to_text())
        ),
    }
}

/// The exported environment as `export` statements, the way POSIX specifies:
/// names and values suitable for re-input.
fn rendered_exports(env: &Env) -> String {
    let vars = env.vars.read();
    let environment = match vars.get("env") {
        Some(Val::Map(map)) => Some(map),
        _ => None,
    };
    let mut names: Vec<String> = environment
        .map(|map| map.keys().map(|key| key.to_string()).collect())
        .unwrap_or_default();
    names.sort();
    let mut rendered = String::new();
    for name in names {
        // A shell variable wins over the environment entry: `export X=1` keeps
        // both, and a name imported from the process environment has no shell
        // variable at all.
        let value = vars
            .get(&name)
            .cloned()
            .or_else(|| environment.and_then(|map| map.get(&ustr::ustr(&name)).cloned()))
            .unwrap_or(Val::String(String::new()));
        rendered.push_str(&format!(
            "export {name}={}\n",
            shell_quoted(&value.to_text())
        ));
    }
    rendered
}

async fn declaration_builtin(
    command: &str,
    args: &[String],
    env: &Env,
    positional: &[String],
    readonly_default: bool,
    fatal: bool,
) -> Result<i32, PosixError> {
    use std::io::Write;
    let mut array = false;
    let mut associative = false;
    let mut integer = false;
    let mut readonly = readonly_default;
    let mut exported = false;
    let mut print = false;
    let mut global = false;
    let mut functions = false;
    let mut operands = Vec::new();

    let mut index = 0usize;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--" {
            operands.extend(args[index + 1..].iter().cloned());
            break;
        }
        if !argument.starts_with('-') {
            operands.push(argument.clone());
            index += 1;
            continue;
        }
        for option in argument[1..].chars() {
            match option {
                'a' => array = true,
                'A' => associative = true,
                'i' => integer = true,
                'r' => readonly = true,
                'x' => exported = true,
                'p' => print = true,
                'g' => global = true,
                'f' | 'F' => functions = true,
                _ => {
                    let message = format!("{command}: -{option}: invalid option");
                    return utility_error(env, fatal, &message, 2).await;
                }
            }
        }
        index += 1;
    }

    if functions {
        let names = if operands.is_empty() {
            env.posix_fns.read().keys().cloned().collect::<Vec<_>>()
        } else {
            operands.clone()
        };
        let mut rendered = String::new();
        for name in names {
            if env.posix_fns.read().contains_key(&name) {
                rendered.push_str(&format!("{name} ()\n{{\n}}\n"));
            }
        }
        let written = emit(env, command, &rendered).await?;
        return Ok(if written != 0 { written } else { 0 });
    }

    if print || operands.is_empty() {
        // Each command reports a different set: `readonly` the variables that
        // are readonly, `local` the current function's own frame, and
        // `declare`/`typeset` every shell variable.
        let mut names: Vec<String> = match command {
            "readonly" => env.posix_readonly.read().iter().cloned().collect(),
            "local" => match &env.local_vars {
                Some(locals) => locals
                    .frame()
                    .read()
                    .iter()
                    .map(|(name, _)| name.to_string())
                    .collect(),
                None => {
                    report(env, "local: can only be used in a function").await;
                    return Ok(1);
                }
            },
            _ => env.vars.read().keys().cloned().collect(),
        };
        names.sort();

        let mut missing = 0;
        if !operands.is_empty() {
            if matches!(command, "declare" | "typeset") {
                for operand in &operands {
                    if !names.contains(operand) {
                        report(env, &format!("{command}: {operand}: not found")).await;
                        missing += 1;
                    }
                }
            }
            names.retain(|name| operands.contains(name));
        }

        let readonly_names = env.posix_readonly.read().clone();
        let exported_names = match env.vars.read().get("env") {
            Some(Val::Map(map)) => map.keys().map(|key| key.to_string()).collect(),
            _ => Vec::new(),
        };
        let mut rendered = String::new();
        for name in names {
            let value = env
                .local_vars
                .as_ref()
                .and_then(|locals| locals.get(&name))
                .or_else(|| env.vars.read().get(&name).cloned());
            let Some(value) = value else { continue };
            let attributes = Declaration {
                readonly: readonly_names.contains(&name),
                exported: exported_names.contains(&name),
            };
            rendered.push_str(&declaration_text(command, &name, &value, attributes));
            rendered.push('\n');
        }
        let written = emit(env, command, &rendered).await?;
        return Ok(if missing > 0 {
            1
        } else if written != 0 {
            written
        } else {
            0
        });
    }

    for operand in operands {
        let (name, raw) = match operand.split_once('=') {
            Some(parts) => parts,
            None => {
                if readonly {
                    env.posix_readonly.write().insert(operand.clone());
                }
                if env.local_vars.is_some() && command != "readonly" && !global {
                    if let Some(locals) = &env.local_vars {
                        locals.declare(&operand, Val::Null);
                    }
                } else if exported {
                    env.export_existing_var(&operand);
                }
                continue;
            }
        };
        let mut value = match parse_declared_value(raw, integer, env, positional) {
            Ok(value) => value,
            Err(error) => {
                let message = format!("{command}: {name}: {error}");
                return utility_error(env, fatal, &message, 1).await;
            }
        };
        if associative && let Val::List(items) = value {
            let mut map = fshell_core::FxIndexMap::default();
            for (position, item) in items.into_iter().enumerate() {
                map.insert(ustr::ustr(&position.to_string()), item);
            }
            value = Val::Map(map);
        } else if array && let Val::String(text) = value {
            value = Val::List(vec![Val::String(text)]);
        }
        if readonly {
            env.posix_readonly.write().insert(name.to_string());
        }
        let local_scope = env.local_vars.is_some() && command != "readonly" && !global;
        if local_scope {
            if let Some(locals) = &env.local_vars {
                locals.declare(name, value);
            }
        } else if exported {
            env.set_exported_var(name, value);
        } else {
            env.set_shell_var(name, value);
        }
    }
    let _ = std::io::stdout().flush();
    Ok(0)
}

/// Text form of an assignment for a command's environment and prefix list.
fn assignment_text(value: &Val) -> String {
    match value {
        Val::List(items) => items.iter().map(Val::to_text).collect::<Vec<_>>().join(" "),
        Val::Map(map) => map.values().map(Val::to_text).collect::<Vec<_>>().join(" "),
        other => other.to_text(),
    }
}

pub(crate) fn store_assignment(
    env: &Env,
    name: &str,
    value: Val,
    append: bool,
) -> Result<(), fshell_engine::EngineError> {
    if env.posix_readonly.read().contains(name) {
        return Err(fshell_engine::EngineError::Generic {
            message: format!("{name}: readonly variable"),
            span: None,
        });
    }
    let stored = if append {
        match (env.vars.read().get(name).cloned(), value) {
            (Some(Val::List(mut existing)), Val::List(mut items)) => {
                existing.append(&mut items);
                Val::List(existing)
            }
            (Some(Val::Map(mut existing)), Val::Map(items)) => {
                for (key, value) in items {
                    existing.insert(key, value);
                }
                Val::Map(existing)
            }
            (Some(Val::String(existing)), Val::String(value)) => {
                Val::String(format!("{existing}{value}"))
            }
            (Some(Val::List(mut existing)), other) => {
                let text = existing.first().map(Val::to_text).unwrap_or_default();
                let appended = format!("{text}{}", other.to_text());
                if existing.is_empty() {
                    existing.push(Val::String(appended));
                } else {
                    existing[0] = Val::String(appended);
                }
                Val::List(existing)
            }
            (_, value) => value,
        }
    } else {
        value
    };
    if let Some(locals) = &env.local_vars
        && locals.update(name, stored.clone())
    {
        return Ok(());
    }
    if env.options.read().allexport {
        env.set_exported_var(name, stored);
    } else {
        env.vars.write().insert(name.to_string(), stored);
    }
    Ok(())
}

fn store_array_element(
    env: &Env,
    name: &str,
    index: &str,
    value: Val,
    append: bool,
    positional: &[String],
) -> Result<(), fshell_engine::EngineError> {
    if env.posix_readonly.read().contains(name) {
        return Err(fshell_engine::EngineError::Generic {
            message: format!("{name}: readonly variable"),
            span: None,
        });
    }
    if matches!(env.vars.read().get(name), Some(Val::Map(_))) {
        let key = crate::expand::expand_assignment_word(index, env, positional)?;
        let mut vars = env.vars.write();
        let Some(Val::Map(mut map)) = vars.get(name).cloned() else {
            return Ok(());
        };
        let merged = if append {
            Val::String(format!(
                "{}{}",
                map.get(&ustr::ustr(&key))
                    .map(Val::to_text)
                    .unwrap_or_default(),
                value.to_text()
            ))
        } else {
            value
        };
        map.insert(ustr::ustr(&key), merged);
        vars.insert(name.to_string(), Val::Map(map));
        return Ok(());
    }

    let index: i64 = crate::expand::eval_arithmetic(index, env, positional)?
        .parse()
        .unwrap_or(0);
    let mut vars = env.vars.write();
    let mut items = match vars.get(name).cloned() {
        Some(Val::List(items)) => items,
        Some(Val::String(text)) => vec![Val::String(text)],
        Some(Val::Null) | None => Vec::new(),
        Some(other) => vec![other],
    };
    let length = items.len() as i64;
    let index = if index < 0 { length + index } else { index };
    if index < 0 {
        return Err(fshell_engine::EngineError::Generic {
            message: format!("{name}[{index}]: array index out of range"),
            span: None,
        });
    }
    let index = index as usize;
    while items.len() <= index {
        items.push(Val::String(String::new()));
    }
    if append {
        items[index] = Val::String(format!("{}{}", items[index].to_text(), value.to_text()));
    } else {
        items[index] = value;
    }
    vars.insert(name.to_string(), Val::List(items));
    Ok(())
}

async fn eval_simple_command(
    simple: &SimpleCommand,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<i32, PosixError> {
    let positional = &cfg.positional;

    // POSIX 2.9.1: collect assignments and redirections, expand the command
    // word and arguments, perform the redirections, then expand and perform
    // the assignments left to right.
    let mut assignments: Vec<&Assignment> = Vec::new();
    let mut redirects: Vec<&IoRedirect> = Vec::new();
    for item in simple.prefix.iter().flat_map(|prefix| prefix.0.iter()) {
        match item {
            CommandPrefixOrSuffixItem::AssignmentWord(assign, _) => assignments.push(assign),
            CommandPrefixOrSuffixItem::IoRedirect(r) => redirects.push(r),
            _ => {}
        }
    }

    let cmd_word = simple.word_or_name.as_ref().map(|w| w.value.clone());
    let assignment_context_start =
        declaration_suffix_start(cmd_word.as_deref(), simple.suffix.as_ref(), env);

    let mut args: Vec<String> = match &cmd_word {
        Some(word) => expand_word(
            word,
            env,
            &ExpansionConfig {
                do_glob: !env.options.read().noglob,
                ..Default::default()
            },
            positional,
        )?,
        None => Vec::new(),
    };
    // Process substitutions live for this command: their ends stay bound until
    // the command has finished with them.
    let mut process_substitutions = Vec::new();
    if let Some(suffix) = &simple.suffix {
        for (item_index, item) in suffix.0.iter().enumerate() {
            match item {
                CommandPrefixOrSuffixItem::Word(w) => {
                    let expanded = expand_word(
                        &w.value,
                        env,
                        &ExpansionConfig {
                            do_glob: !env.options.read().noglob,
                            ..Default::default()
                        },
                        positional,
                    )?;
                    args.extend(expanded);
                }
                // POSIX: `name=value` is an assignment only *before* the command
                // word. After it the word is an ordinary argument, so rebuild its
                // source text and expand it exactly like any other word — which is
                // what makes `make PREFIX=/usr`, `git -c foo=bar` and `argvdump n=1`
                // behave. Position is structural, not textual: brush records it by
                // placing the item in `prefix` or `suffix`, and this is the suffix
                // loop, so the information is already here and must not be folded
                // into the prefix assignment path.
                CommandPrefixOrSuffixItem::AssignmentWord(assign, _) => {
                    let name = match &assign.name {
                        AssignmentName::VariableName(n) => n.clone(),
                        AssignmentName::ArrayElementName(n, idx) => format!("{}[{}]", n, idx),
                    };
                    if assignment_context_start.is_some_and(|start| item_index >= start) {
                        let value = match &assign.value {
                            AssignmentValue::Scalar(word) => {
                                expand_assignment_word(&word.value, env, positional)?
                            }
                            AssignmentValue::Array(elements) => {
                                let mut parts = Vec::new();
                                for (key, word) in elements {
                                    let element =
                                        expand_assignment_word(&word.value, env, positional)?;
                                    let quoted = quote_shell_word(&element);
                                    match key {
                                        Some(key) => {
                                            let key = expand_assignment_word(
                                                &key.value, env, positional,
                                            )?;
                                            parts.push(format!(
                                                "[{}]={}",
                                                quote_shell_word(&key),
                                                quoted
                                            ));
                                        }
                                        None => parts.push(quoted),
                                    }
                                }
                                format!("({})", parts.join(" "))
                            }
                        };
                        args.push(format!("{name}={value}"));
                        continue;
                    }
                    // `Word::value` is the raw, unexpanded source text, including
                    // any quoting, so the rebuilt word re-parses with its quotes.
                    let raw = match &assign.value {
                        AssignmentValue::Scalar(word) => format!("{name}={}", word.value),
                        // Arrays are outside the POSIX subset this engine promises;
                        // render the word literally rather than dropping the argument.
                        AssignmentValue::Array(elems) => {
                            let joined = elems
                                .iter()
                                .map(|(_, w)| w.value.as_str())
                                .collect::<Vec<_>>()
                                .join(" ");
                            format!("{name}=({joined})")
                        }
                    };
                    let expanded = expand_word(
                        &raw,
                        env,
                        &ExpansionConfig {
                            do_glob: !env.options.read().noglob,
                            ..Default::default()
                        },
                        positional,
                    )?;
                    args.extend(expanded);
                }
                CommandPrefixOrSuffixItem::IoRedirect(r) => {
                    redirects.push(r);
                }
                CommandPrefixOrSuffixItem::ProcessSubstitution(kind, subshell) => {
                    args.push(start_process_substitution(
                        kind,
                        subshell,
                        env,
                        cfg,
                        &mut process_substitutions,
                    )?);
                }
            }
        }
    }

    let redirected = match Redirected::apply(env, &redirects, positional) {
        Ok(applied) => applied,
        Err(error) => {
            return redirection_failed(env, cfg, args.first().map(String::as_str), error).await;
        }
    };

    // Each name's shell value and command-environment value before this
    // command assigned it, so temporary assignments can be undone.
    let mut prior: Vec<(String, Option<Val>, Option<Val>)> = Vec::new();
    let mut prefix_assignments: Vec<(String, String)> = Vec::new();
    let (assigned, substitution_status) = crate::expand::tracking_substitutions(|| {
        for assign in &assignments {
            let (name, index) = match &assign.name {
                AssignmentName::VariableName(name) => (name.clone(), None),
                AssignmentName::ArrayElementName(name, index) => {
                    (name.clone(), Some(index.as_str()))
                }
            };
            let value = crate::expand::expand_assignment_value(assign, env, positional)?;
            let text = assignment_text(&value);
            // A later value sees an earlier one: `a=1 b=$a`.
            {
                let vars = env.vars.read();
                if !prior.iter().any(|(n, _, _)| *n == name) {
                    let in_env = match vars.get("env") {
                        Some(Val::Map(map)) => map.get(&ustr::ustr(&name)).cloned(),
                        _ => None,
                    };
                    prior.push((name.clone(), vars.get(&name).cloned(), in_env));
                }
            }
            match index {
                Some(index) => {
                    store_array_element(env, &name, index, value, assign.append, positional)?
                }
                None => {
                    store_assignment(env, &name, value, assign.append)?;
                }
            }
            prefix_assignments.push((name, text));
        }
        Ok::<(), PosixError>(())
    });
    assigned?;
    if env.options.read().xtrace {
        trace_command(env, &prefix_assignments, &args, positional).await;
    }

    // A command word that expands to nothing hands the role to the next field;
    // with no fields at all the assignments stay in this shell.
    if args.is_empty() {
        // The status is that of the last command substitution performed, or
        // zero: `false; x=1` succeeds, `x=$(exit 3)` fails with 3.
        let status = substitution_status.unwrap_or(0);
        env.set_exit_code(status as i64);
        return Ok(status);
    }
    let mut cmd_name = args.remove(0);

    // Resolve executable `command` wrappers before prefix-assignment handling.
    // Lookup forms stay as the `command` builtin for execution.
    let mut suppress_function_lookup = false;
    let mut search_path_override = None;
    let mut command_action = None;
    loop {
        if cmd_name != "command"
            || (!suppress_function_lookup && get_posix_function(env, "command").is_some())
        {
            break;
        }
        match crate::posix_builtins::command::parse_command_args(&args) {
            crate::posix_builtins::command::CommandAction::Execute {
                command_name,
                args: command_args,
                use_default_path,
            } => {
                cmd_name = command_name;
                args = command_args;
                suppress_function_lookup = true;
                search_path_override = use_default_path
                    .then_some(crate::posix_builtins::command::default_path().to_string());
            }
            action => {
                command_action = Some(action);
                break;
            }
        }
    }

    // `exec` with only redirections applies them to the shell itself.
    if cmd_name == "exec" && args.is_empty() && get_posix_function(env, "exec").is_none() {
        redirected.persist();
        return Ok(0);
    }

    // `command` suppresses the special properties of special builtins. In
    // particular, a prefix assignment before `command export` is temporary.
    let is_special_decl_cmd =
        !suppress_function_lookup && matches!(cmd_name.as_str(), "export" | "readonly");
    let is_regular_decl_cmd = matches!(cmd_name.as_str(), "declare" | "typeset" | "local")
        && (suppress_function_lookup || get_posix_function(env, &cmd_name).is_none());
    let is_decl_cmd = is_special_decl_cmd || is_regular_decl_cmd;

    // A declaration builtin declares a shell variable; only a plain command's
    // prefix assignment becomes part of that command's environment.
    if !is_decl_cmd && let Some(Val::Map(map)) = env.vars.write().get_mut("env") {
        for (name, value) in &prefix_assignments {
            map.insert(ustr::ustr(name), Val::String(value.clone()));
        }
    }

    let res = eval_simple_command_inner(
        &cmd_name,
        &args,
        &prefix_assignments,
        env,
        cfg,
        suppress_function_lookup,
        search_path_override.as_deref(),
        command_action,
    )
    .await;

    if is_decl_cmd {
        for (name, _) in prefix_assignments {
            let val = env.vars.read().get(name.as_str()).cloned();
            if let Some(val) = val {
                if cmd_name == "export" {
                    env.set_exported_var(name.as_str(), val);
                } else {
                    // `local`/`readonly`/`declare`/`typeset` declare a shell
                    // variable; they must not export it to the environment.
                    env.set_shell_var(name.as_str(), val);
                }
            }
        }
    } else if !prior.is_empty() {
        let mut vars = env.vars.write();
        for (name, shell_value, env_value) in prior.into_iter().rev() {
            match shell_value {
                Some(value) => vars.insert(name.clone(), value),
                None => vars.remove(&name),
            };
            if let Some(Val::Map(map)) = vars.get_mut("env") {
                match env_value {
                    Some(value) => map.insert(ustr::ustr(&name), value),
                    None => map.shift_remove(&ustr::ustr(&name)),
                };
            }
        }
    }

    res
}

#[allow(clippy::too_many_arguments)]
async fn eval_simple_command_inner(
    cmd_name: &str,
    args: &[String],
    prefix_assignments: &[(String, String)],
    env: &Env,
    cfg: &EvalConfig,
    suppress_function_lookup: bool,
    search_path_override: Option<&str>,
    command_action: Option<crate::posix_builtins::command::CommandAction>,
) -> Result<i32, PosixError> {
    if !suppress_function_lookup
        && !crate::posix_builtins::type_cmd::is_special_builtin(cmd_name)
        && let Some(func_body) = get_posix_function(env, cmd_name)
    {
        let depth = env.call_depth + 1;
        if depth > MAX_CALL_DEPTH {
            return Err(PosixError::Engine(EngineError::Generic {
                message: format!("{cmd_name}: calls nested more than {MAX_CALL_DEPTH} deep"),
                span: None,
            }));
        }
        let positional_scope = crate::positional::Scope::new(env, args);
        let mut fn_env = env.push_scope(fshell_engine::Frame::new());
        fn_env.call_depth = depth;
        let fn_cfg = EvalConfig {
            positional: args.to_vec(),
            errexit: cfg.errexit,
            loops: 0,
        };
        let result = if depth.is_multiple_of(CALLS_PER_TASK) {
            let caller = (env.clone(), cfg.clone());
            tokio::spawn(async move {
                run_function_body(&func_body, &fn_env, &fn_cfg, &caller.0, &caller.1).await
            })
            .await
            .map_err(|error| {
                PosixError::Engine(EngineError::Generic {
                    message: format!("{cmd_name}: {error}"),
                    span: None,
                })
            })?
        } else {
            run_function_body(&func_body, &fn_env, &fn_cfg, env, cfg).await
        };
        drop(positional_scope);
        // `return` ends the function, not the script that called it: a caller sees
        // the status the function returned with and carries on.
        return match result {
            Ok(code) => Ok(code),
            Err(PosixError::Return(code)) => {
                env.set_exit_code(code as i64);
                Ok(code)
            }
            Err(other) => Err(other),
        };
    }

    let fatal =
        !suppress_function_lookup && crate::posix_builtins::type_cmd::is_special_builtin(cmd_name);

    match cmd_name {
        ":" | "true" => return Ok(0),
        "false" => return Ok(1),
        "exit" => {
            if args.len() > 1 {
                return utility_error(env, fatal, "exit: too many arguments", 1).await;
            }
            let code = match parse_status_argument(args.first(), env.exit_code()) {
                Ok(code) => code,
                Err(error) => {
                    report(env, &format!("exit: {error}")).await;
                    return Err(PosixError::Exit(2));
                }
            };
            return Err(PosixError::Exit(code));
        }
        "return" => {
            if args.len() > 1 {
                return utility_error(env, fatal, "return: too many arguments", 1).await;
            }
            let code = match parse_status_argument(args.first(), env.exit_code()) {
                Ok(code) => code,
                Err(error) => {
                    let message = format!("return: {error}");
                    return utility_error(env, fatal, &message, 2).await;
                }
            };
            return Err(PosixError::Return(code));
        }
        "local" => {
            if env.local_vars.is_none() {
                report(env, "local: can only be used in a function").await;
                return Ok(1);
            }
            return declaration_builtin(cmd_name, args, env, &cfg.positional, false, false).await;
        }
        "declare" | "typeset" => {
            return declaration_builtin(cmd_name, args, env, &cfg.positional, false, false).await;
        }
        "readonly" => {
            return declaration_builtin(cmd_name, args, env, &cfg.positional, true, fatal).await;
        }
        "break" | "continue" => {
            let count = match args {
                [] => 1,
                [count] => match count.parse::<usize>() {
                    Ok(count) if count > 0 => count,
                    _ => {
                        let message = format!("{cmd_name}: {count}: loop count out of range");
                        return utility_error(env, fatal, &message, 2).await;
                    }
                },
                _ => {
                    let message = format!("{cmd_name}: too many arguments");
                    return utility_error(env, fatal, &message, 2).await;
                }
            };
            // Outside a loop there is nothing to leave; a count beyond the
            // enclosing loops leaves all of them.
            if cfg.loops == 0 {
                return Ok(0);
            }
            let count = count.min(cfg.loops);
            return Err(if cmd_name == "break" {
                PosixError::Break(count)
            } else {
                PosixError::Continue(count)
            });
        }
        "shift" => {
            if args.len() > 1 {
                return utility_error(env, fatal, "shift: too many arguments", 2).await;
            }
            let n = match args.first() {
                None => 1,
                Some(value) => match value.parse::<usize>() {
                    Ok(n) => n,
                    Err(error) => {
                        let message = format!("shift: invalid count {:?}: {}", value, error);
                        return utility_error(env, fatal, &message, 2).await;
                    }
                },
            };
            match crate::posix_builtins::shift::shift_posix(env, n) {
                Ok(()) => return Ok(0),
                Err(error) => {
                    report(env, &error.to_string()).await;
                    return Ok(1);
                }
            }
        }
        "set" => {
            return Ok(match crate::posix_builtins::shift::set_posix(env, args) {
                // `set -o` prints the options as the command's own stdout.
                Ok(Some(text)) => emit(env, cmd_name, &text).await?,
                Ok(None) => 0,
                Err(message) => return utility_error(env, fatal, &message, 2).await,
            });
        }
        "unset" => {
            let mut unset_fns_only = false;
            let mut unset_vars_only = false;
            let mut names: Vec<String> = Vec::new();
            let mut options_end = false;
            for a in args {
                match a.as_str() {
                    _ if options_end => names.push(a.clone()),
                    "--" => options_end = true,
                    "-f" => {
                        unset_fns_only = true;
                        unset_vars_only = false;
                    }
                    "-v" => {
                        unset_fns_only = false;
                        unset_vars_only = true;
                    }
                    // bash's name-reference form unsets the variable the name
                    // refers to; this shell has no references, so it is `-v`.
                    "-n" => {
                        unset_fns_only = false;
                        unset_vars_only = true;
                    }
                    s if s.starts_with('-') && s.len() > 1 => {
                        let message = format!("unset: {s}: invalid option");
                        return utility_error(env, fatal, &message, 2).await;
                    }
                    _ => names.push(a.clone()),
                }
            }
            for name in names {
                if !unset_fns_only && env.posix_readonly.read().contains(&name) {
                    let message = format!("unset: {name}: readonly variable");
                    return utility_error(env, fatal, &message, 1).await;
                }
                if unset_fns_only {
                    env.posix_fns.write().remove(&name);
                    {
                        let mut fns = env.fns.write();
                        fns.remove(&name);
                    }
                } else if unset_vars_only {
                    env.unset_var(&name);
                } else {
                    // Default: unset both var and function (bash parity)
                    env.unset_var(&name);
                    env.posix_fns.write().remove(&name);
                    {
                        let mut fns = env.fns.write();
                        fns.remove(&name);
                    }
                }
            }
            return Ok(0);
        }
        "export" => {
            let mut print = false;
            let mut unexport = false;
            let mut operands = Vec::new();
            for argument in args {
                match argument.as_str() {
                    "-p" => print = true,
                    "-n" => unexport = true,
                    "--" => {}
                    other if other.starts_with('-') && other.len() > 1 => {
                        let message = format!("export: {other}: invalid option");
                        return utility_error(env, fatal, &message, 2).await;
                    }
                    _ => operands.push(argument.clone()),
                }
            }
            if print {
                let rendered = rendered_exports(env);
                let written = emit(env, cmd_name, &rendered).await?;
                return Ok(if written != 0 { written } else { 0 });
            }
            if unexport {
                let mut vars = env.vars.write();
                if let Some(Val::Map(environment)) = vars.get_mut("env") {
                    for name in &operands {
                        environment.shift_remove(&ustr::ustr(name));
                    }
                }
                return Ok(0);
            }
            let mut exports = Vec::new();
            for (name, val) in prefix_assignments {
                exports.push(format!("{}={}", name, val));
            }
            exports.extend(operands);
            if exports.is_empty() {
                let rendered = rendered_exports(env);
                let written = emit(env, cmd_name, &rendered).await?;
                return Ok(if written != 0 { written } else { 0 });
            }
            // Operands arrive expanded, exactly once, like every argument.
            for arg in &exports {
                if let Some((name, value)) = arg.split_once('=') {
                    env.set_exported_var(name, Val::String(value.to_string()));
                } else {
                    // export VAR without value: promote existing shell var
                    env.export_existing_var(arg);
                }
            }
            return Ok(0);
        }
        "read" => {
            return Ok(
                match crate::posix_builtins::read_cmd::read_posix(args, env).await {
                    Ok(code) => code,
                    Err((code, message)) => {
                        report(env, &message).await;
                        code
                    }
                },
            );
        }
        "mapfile" | "readarray" => {
            let mut strip_newline = false;
            let mut array_name = "MAPFILE".to_string();
            let mut count: Option<usize> = None;
            let mut skip = 0usize;
            let mut descriptor_number = 0i32;
            let mut origin = 0usize;
            let mut index = 0usize;
            while index < args.len() {
                let argument = &args[index];
                if argument == "--" {
                    index += 1;
                    break;
                }
                if !argument.starts_with('-') || argument == "-" {
                    break;
                }
                let mut position = 1usize;
                while position < argument.len() {
                    let option = argument[position..]
                        .chars()
                        .next()
                        .expect("position is inside the argument");
                    position += option.len_utf8();
                    let takes_value = matches!(option, 'n' | 's' | 'u' | 'O' | 'd' | 'C' | 'c');
                    let value = if takes_value {
                        if position < argument.len() {
                            let attached = argument[position..].to_string();
                            position = argument.len();
                            attached
                        } else {
                            index += 1;
                            args.get(index).cloned().unwrap_or_default()
                        }
                    } else {
                        String::new()
                    };
                    match option {
                        't' => strip_newline = true,
                        'n' => count = value.parse().ok(),
                        's' => skip = value.parse().unwrap_or(0),
                        'u' => descriptor_number = value.parse().unwrap_or(0),
                        'O' => origin = value.parse().unwrap_or(0),
                        'd' | 'C' | 'c' => {}
                        _ => {
                            report(env, &format!("{cmd_name}: -{option}: invalid option")).await;
                            return Ok(2);
                        }
                    }
                }
                index += 1;
            }
            if let Some(name) = args.get(index) {
                array_name = name.clone();
            }
            let Some(descriptor) = env.descriptor(descriptor_number) else {
                report(
                    env,
                    &format!("{cmd_name}: {descriptor_number}: Bad file descriptor"),
                )
                .await;
                return Ok(1);
            };
            // Lines from the terminal need its own discipline: the session
            // holds it raw for the line editor, which is not reading while
            // this command runs.
            let _cooked = if unsafe { libc::isatty(descriptor.as_raw_fd()) } == 1 {
                match fshell_engine::cook_terminal_for_reading() {
                    Ok(cooked) => Some(cooked),
                    Err(error) => {
                        report(env, &format!("{cmd_name}: {error}")).await;
                        return Ok(1);
                    }
                }
            } else {
                None
            };
            for _ in 0..skip {
                if fshell_engine::descriptors::read_line(&descriptor)
                    .await
                    .ok()
                    .flatten()
                    .is_none()
                {
                    break;
                }
            }
            let mut items = vec![Val::String(String::new()); origin];
            loop {
                if count.is_some_and(|limit| items.len().saturating_sub(origin) >= limit) {
                    break;
                }
                match fshell_engine::descriptors::read_line(&descriptor).await {
                    Ok(Some(mut line)) => {
                        if strip_newline && line.last() == Some(&b'\n') {
                            line.pop();
                        }
                        items.push(Val::String(String::from_utf8_lossy(&line).into_owned()));
                    }
                    Ok(None) => break,
                    Err(error) => {
                        report(env, &format!("{cmd_name}: read error: {error}")).await;
                        return Ok(1);
                    }
                }
            }
            env.set_shell_var(&array_name, Val::List(items));
            return Ok(0);
        }
        "printf" => {
            let mut arguments = args;
            let mut target = None;
            if arguments.first().map(String::as_str) == Some("-v") {
                if arguments.len() < 3 {
                    report(env, "printf: -v requires a variable name and a format").await;
                    return Ok(2);
                }
                target = Some(arguments[1].clone());
                arguments = &arguments[2..];
            }
            if arguments.first().map(String::as_str) == Some("--") {
                arguments = &arguments[1..];
            }
            let Some(format) = arguments.first() else {
                report(env, "printf: missing format").await;
                return Ok(2);
            };
            let result = fshell_core::printf::printf(format, &arguments[1..]);
            for diagnostic in &result.diagnostics {
                report(env, diagnostic).await;
            }
            let status = i32::from(!result.diagnostics.is_empty());
            if let Some(target) = target {
                let Ok(text) = String::from_utf8(result.output) else {
                    report(env, "printf: -v: the output is not UTF-8 text").await;
                    return Ok(1);
                };
                if let Some((name, index)) = split_array_element(&target) {
                    store_array_element(
                        env,
                        &name,
                        index,
                        Val::String(text),
                        false,
                        &cfg.positional,
                    )?;
                } else {
                    env.set_shell_var(&target, Val::String(text));
                }
                return Ok(status);
            }
            let written = emit_bytes(env, cmd_name, &result.output).await?;
            return Ok(if written != 0 { written } else { status });
        }
        "getopts" => {
            let mut diagnostics = Vec::new();
            let result = crate::posix_builtins::getopts::getopts_posix(args, env, &mut diagnostics);
            for diagnostic in &diagnostics {
                report(env, diagnostic).await;
            }
            return Ok(match result {
                Ok(code) => code,
                Err(message) => {
                    report(env, &message).await;
                    2
                }
            });
        }
        "type" => {
            let mut diagnostics = Vec::new();
            let (code, rendered) =
                match crate::posix_builtins::type_cmd::type_posix(args, env, &mut diagnostics) {
                    Ok(result) => result,
                    Err(message) => {
                        diagnostics.push(message);
                        (2, String::new())
                    }
                };
            let written = emit(env, cmd_name, &rendered).await?;
            for diagnostic in &diagnostics {
                report(env, diagnostic).await;
            }
            return Ok(if written != 0 { written } else { code });
        }
        "command" => {
            let action = command_action
                .unwrap_or_else(|| crate::posix_builtins::command::parse_command_args(args));
            match action {
                crate::posix_builtins::command::CommandAction::Noop => {
                    return Ok(0);
                }
                crate::posix_builtins::command::CommandAction::Error(error) => {
                    report(env, &format!("command: {error}")).await;
                    return Ok(2);
                }
                crate::posix_builtins::command::CommandAction::Lookup {
                    names,
                    verbose,
                    use_default_path,
                } => {
                    let path_override =
                        use_default_path.then_some(crate::posix_builtins::command::default_path());
                    let (code, rendered) = crate::posix_builtins::command::lookup_commands(
                        &names,
                        verbose,
                        env,
                        path_override,
                    );
                    let written = emit(env, cmd_name, &rendered).await?;
                    return Ok(if written != 0 { written } else { code });
                }
                crate::posix_builtins::command::CommandAction::Execute { .. } => {
                    return Err(PosixError::Engine(EngineError::Generic {
                        message: "command execution was not unwrapped before POSIX dispatch"
                            .to_string(),
                        span: None,
                    }));
                }
            }
        }
        // `eval` runs its text as part of this command list: its `exit`,
        // `return`, `break` and `continue` act on the caller.
        "eval" => {
            if args.is_empty() {
                return Ok(0);
            }
            let parsed = match crate::parser::parse_posix_script_named(&args.join(" "), "<eval>") {
                Ok(parsed) => parsed,
                Err(error) => {
                    env.render_posix_diagnostic(&error.diagnostic());
                    return utility_status(env, fatal, 2);
                }
            };
            return eval_program(&parsed, env, cfg).await;
        }
        "test" | "[" => {
            let test_args: &[String] = if cmd_name == "[" {
                if args.last().map(|s| s.as_str()) == Some("]") {
                    &args[..args.len().saturating_sub(1)]
                } else {
                    args
                }
            } else {
                args
            };
            let code = match eval_test_args(test_args, env) {
                Ok(true) => 0,
                Ok(false) => 1,
                Err(error) => {
                    report(env, &format!("test: {error}")).await;
                    2
                }
            };
            return Ok(code);
        }
        "shopt" => {
            let mut enable = true;
            let mut quiet = false;
            let mut names = Vec::new();
            for argument in args {
                match argument.as_str() {
                    "-s" => enable = true,
                    "-u" => enable = false,
                    "-q" => quiet = true,
                    "-p" => {}
                    other if other.starts_with('-') && other.len() > 1 => {
                        report(env, &format!("shopt: {other}: invalid option")).await;
                        return Ok(2);
                    }
                    name => names.push(name.to_string()),
                }
            }
            if names.is_empty() {
                let values = {
                    let options = env.options.read();
                    [
                        ("nullglob", options.nullglob),
                        ("nocaseglob", options.nocaseglob),
                    ]
                };
                for (name, value) in values {
                    if !quiet {
                        let _ = emit(
                            env,
                            cmd_name,
                            &format!(
                                "{name}\t{}
",
                                if value { "on" } else { "off" }
                            ),
                        )
                        .await?;
                    }
                }
                return Ok(0);
            }
            for name in names {
                match name.as_str() {
                    "nullglob" => env.options.write().nullglob = enable,
                    "nocaseglob" => env.options.write().nocaseglob = enable,
                    "globstar" => env.options.write().globstar = enable,
                    other => {
                        if !quiet {
                            report(env, &format!("shopt: {other}: unsupported option")).await;
                        }
                        return Ok(1);
                    }
                }
            }
            return Ok(0);
        }
        "let" => {
            let mut status = 0;
            for expression in args {
                match eval_arithmetic_command(expression, env) {
                    Ok(value) => status = if value != 0 { 0 } else { 1 },
                    Err(error) => return Err(error),
                }
            }
            return Ok(status);
        }
        "echo" => {
            let mut no_newline = false;
            let mut interpret_escapes = false;
            let mut start = 0;
            for argument in args {
                if argument.len() < 2 || !argument.starts_with('-') {
                    break;
                }
                if !argument[1..].chars().all(|c| matches!(c, 'n' | 'e' | 'E')) {
                    break;
                }
                for option in argument[1..].chars() {
                    match option {
                        'n' => no_newline = true,
                        'e' => interpret_escapes = true,
                        'E' => interpret_escapes = false,
                        _ => {}
                    }
                }
                start += 1;
            }
            let mut text = args[start..].join(" ");
            let mut stopped = false;
            if interpret_escapes {
                let decoded = decode_echo_escapes(&text);
                text = decoded.0;
                stopped = decoded.1;
            }
            if !no_newline && !stopped {
                text.push('\n');
            }
            let written = emit(env, cmd_name, &text).await?;
            return Ok(if written != 0 { written } else { 0 });
        }
        "cd" => {
            return Ok(match crate::posix_builtins::cd::cd_posix(args, env) {
                Ok(Some(line)) => emit(env, cmd_name, &line).await?,
                Ok(None) => 0,
                Err((code, message)) => {
                    report(env, &message).await;
                    code
                }
            });
        }
        "pwd" => {
            return Ok(match crate::posix_builtins::cd::pwd_posix(args, env) {
                Ok(line) => emit(env, cmd_name, &line).await?,
                Err((code, message)) => {
                    report(env, &message).await;
                    code
                }
            });
        }
        "exec" => {
            if args.is_empty() {
                return Ok(0);
            }
            // A standalone `exec` replaces the shell process. In a subshell, a
            // capture or a pipeline stage the environment stands in for a
            // child, so the command runs and that stage leaves with its status.
            if !env.is_subshell
                && !env.is_captured
                && let Some(handler) = env.get_exec_handler()
            {
                let argv: Vec<Val> = args.iter().map(|arg| Val::String(arg.clone())).collect();
                let interactive = env.options.read().interactive;
                let code = match handler(&args[0], argv[1..].to_vec(), env, None) {
                    Ok(()) => 0,
                    Err(error) => {
                        // A correction rides on the report, not in its message.
                        if error.suggestions().is_empty() {
                            report(env, &error.to_string()).await;
                        } else {
                            report_diagnostic(env, &error).await;
                        }
                        fshell_engine::exec_failure_status(&error)
                    }
                };
                if interactive {
                    return Ok(code);
                }
                return Err(PosixError::Exit(code));
            }
            let code = run_external_command(
                &args[0],
                &args[1..],
                prefix_assignments,
                env,
                search_path_override,
            )
            .await?;
            return Err(PosixError::Exit(code));
        }
        "trap" => {
            let rendered = match handle_posix_trap(args, env) {
                Ok(rendered) => rendered,
                Err(TrapError::Usage(message)) => {
                    return utility_error(env, fatal, &message, 2).await;
                }
                Err(TrapError::Condition(message)) => {
                    report(env, &message).await;
                    return Ok(1);
                }
            };
            let written = emit(env, cmd_name, &rendered).await?;
            return Ok(if written != 0 { written } else { 0 });
        }
        "wait" => {
            let code = handle_posix_wait(args, env).await?;
            return Ok(code);
        }
        "umask" => {
            match args.first() {
                None => {
                    // Reading the mask requires a set-then-restore round trip.
                    let current = unsafe { libc::umask(0o022 as libc::mode_t) };
                    unsafe { libc::umask(current) };
                    let text = format!("{:04o}\n", current);
                    let written = emit(env, cmd_name, &text).await?;
                    return Ok(if written != 0 { written } else { 0 });
                }
                Some(mask_arg) => {
                    let parsed = i32::from_str_radix(mask_arg.trim_start_matches('0'), 8)
                        .or_else(|_| i32::from_str_radix(mask_arg, 8));
                    match parsed {
                        Ok(mask) => {
                            unsafe { libc::umask(mask as libc::mode_t) };
                            return Ok(0);
                        }
                        Err(_) => {
                            report(env, &format!("umask: invalid mask: {mask_arg}")).await;
                            return Ok(1);
                        }
                    }
                }
            }
        }
        "alias" => {
            // `alias` / `alias -p` lists all; `alias name` prints one;
            // `alias name=value` defines one. A `name=value` argument is parsed
            // as a prefix assignment, so pull definitions from there too.
            for (name, value) in prefix_assignments {
                env.register_alias(name, value);
            }
            let defines = !prefix_assignments.is_empty() || args.iter().any(|a| a.contains('='));
            let list_all = !defines && (args.is_empty() || args.iter().all(|a| a == "-p"));
            if list_all {
                let mut out = String::new();
                for (name, expansion) in env.get_all_aliases() {
                    out.push_str(&format!("alias {name}='{expansion}'\n"));
                }
                let written = emit(env, cmd_name, &out).await?;
                return Ok(if written != 0 { written } else { 0 });
            }
            let mut listed = String::new();
            let mut status = 0;
            for arg in args {
                if let Some((name, value)) = arg.split_once('=') {
                    env.register_alias(name, value);
                } else if let Some(expansion) = env.get_alias(arg) {
                    listed.push_str(&format!("alias {arg}='{expansion}'\n"));
                } else {
                    report(env, &format!("alias: {arg}: not found")).await;
                    status = 1;
                }
            }
            if listed.is_empty() {
                return Ok(status);
            }
            let written = emit(env, cmd_name, &listed).await?;
            return Ok(if written != 0 { written } else { status });
        }
        "unalias" => {
            if args.iter().any(|a| a == "-a") {
                for (name, _) in env.get_all_aliases() {
                    env.remove_alias(&name);
                }
                return Ok(0);
            }
            let mut status = 0;
            for arg in args {
                if env.remove_alias(arg).is_none() {
                    report(env, &format!("unalias: {arg}: not found")).await;
                    status = 1;
                }
            }
            return Ok(status);
        }
        "ulimit" => {
            // Report or set a soft resource limit. -n files, -c core, -s stack,
            // -v address space, -f file size (default).
            let mut resource = libc::RLIMIT_FSIZE;
            let mut idx = 0;
            if let Some(flag) = args.first().and_then(|a| a.strip_prefix('-')) {
                idx = 1;
                match flag.chars().next() {
                    Some('n') => resource = libc::RLIMIT_NOFILE,
                    Some('c') => resource = libc::RLIMIT_CORE,
                    Some('s') => resource = libc::RLIMIT_STACK,
                    Some('v') => resource = libc::RLIMIT_AS,
                    Some('f') | None => {}
                    Some(other) => {
                        report(env, &format!("ulimit: unsupported option -{other}")).await;
                        return Ok(1);
                    }
                }
            }
            let mut rl = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if unsafe { libc::getrlimit(resource, &mut rl) } != 0 {
                report(
                    env,
                    &format!("ulimit: getrlimit: {}", std::io::Error::last_os_error()),
                )
                .await;
                return Ok(1);
            }
            if let Some(value) = args.get(idx) {
                rl.rlim_cur = if value == "unlimited" {
                    libc::RLIM_INFINITY
                } else {
                    match value.parse::<u64>() {
                        Ok(v) => v as libc::rlim_t,
                        Err(_) => {
                            report(env, &format!("ulimit: invalid value: {value}")).await;
                            return Ok(1);
                        }
                    }
                };
                if unsafe { libc::setrlimit(resource, &rl) } != 0 {
                    report(
                        env,
                        &format!("ulimit: setrlimit: {}", std::io::Error::last_os_error()),
                    )
                    .await;
                    return Ok(1);
                }
                return Ok(0);
            }
            let text = if rl.rlim_cur == libc::RLIM_INFINITY {
                "unlimited\n".to_string()
            } else if resource == libc::RLIMIT_FSIZE {
                // POSIX reports the file-size limit in 512-byte blocks.
                format!("{}\n", rl.rlim_cur / 512)
            } else {
                format!("{}\n", rl.rlim_cur)
            };
            let written = emit(env, cmd_name, &text).await?;
            return Ok(if written != 0 { written } else { 0 });
        }
        "times" => {
            return Ok(0);
        }
        "hash" => {
            // hash -r clears the command hash table (= PATH cache) so mutated
            // PATH is respected. venv activate/deactivate rely on this.
            if args.iter().any(|a| a == "-r") {
                fshell_engine::invalidate_path_cache();
            }
            return Ok(0);
        }
        "dot" | "." | "source" => {
            let Some(path) = args.first() else {
                let message = format!("{cmd_name}: filename argument required");
                return utility_error(env, fatal, &message, 2).await;
            };
            let Some(source_path) = find_dot_script(path, env) else {
                let message = format!("{cmd_name}: {path}: not found");
                return utility_error(env, fatal, &message, 1).await;
            };
            if let Err(error) = env.enforce_capability(
                cmd_name,
                fshell_engine::CapAction::ReadFile(source_path.clone()),
            ) {
                let message = format!("{cmd_name}: {path}: {error}");
                return utility_error(env, fatal, &message, 1).await;
            }
            let content = match std::fs::read_to_string(&source_path) {
                Ok(content) => content,
                Err(error) => {
                    let message = format!(
                        "{cmd_name}: {path}: {}",
                        fshell_core::diagnostic::os_message(&error)
                    );
                    return utility_error(env, fatal, &message, 1).await;
                }
            };
            let parsed = match crate::parser::parse_posix_script_named(
                &content,
                &source_path.to_string_lossy(),
            ) {
                Ok(parsed) => parsed,
                Err(error) => {
                    env.render_posix_diagnostic(&error.diagnostic());
                    return utility_status(env, fatal, 2);
                }
            };
            // Operands become the positional parameters for the duration of the
            // file; without operands it sees the caller's.
            let operands = &args[1..];
            let _positional =
                (!operands.is_empty()).then(|| crate::positional::Scope::new(env, operands));
            let dot_cfg = EvalConfig {
                positional: if operands.is_empty() {
                    cfg.positional.clone()
                } else {
                    operands.to_vec()
                },
                errexit: cfg.errexit,
                loops: cfg.loops,
            };
            return match eval_program(&parsed, env, &dot_cfg).await {
                Ok(code) | Err(PosixError::Return(code)) => Ok(code),
                Err(other) => Err(other),
            };
        }
        _ => {}
    }

    // Job control is shared with the native engine: run `jobs`, `kill`, `fg`,
    // `bg` and `disown` through the registered builtin so both engines report
    // and signal the same job table.
    if matches!(cmd_name, "jobs" | "kill" | "fg" | "bg" | "disown")
        && let Some(handler) = env.get_builtin(cmd_name)
    {
        let argv: Vec<Val> = args.iter().map(|a| Val::String(a.clone())).collect();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<fshell_engine::PipelinePayload>(64);
        if let Err(error) = handler(None, argv, env, tx.into(), None) {
            report(env, &error.to_string()).await;
            return Ok(1);
        }
        let mut status = 0;
        while let Some(payload) = rx.recv().await {
            if let fshell_engine::PipelinePayload::Data(val) = payload {
                let mut text = val.to_text();
                text.push('\n');
                status = status.max(emit(env, cmd_name, &text).await?);
            }
        }
        return Ok(status);
    }

    // Fallback: subprocess execution with full I/O piping and redirections
    run_external_command(
        cmd_name,
        args,
        prefix_assignments,
        env,
        search_path_override,
    )
    .await
}

/// Locate a `.` operand: a name with a slash is a path, anything else is
/// searched for along PATH (readable, not necessarily executable) and then,
/// as bash does, in the current directory.
fn find_dot_script(name: &str, env: &Env) -> Option<std::path::PathBuf> {
    if name.contains('/') {
        let path = env.resolve_path(name);
        return path.is_file().then_some(path);
    }
    let search = env
        .vars
        .read()
        .get("PATH")
        .map(Val::to_text)
        .unwrap_or_default();
    search
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| env.resolve_path(dir).join(name))
        .chain(std::iter::once(env.resolve_path(name)))
        .find(|candidate| candidate.is_file())
}

fn parse_status_argument(value: Option<&String>, default: i64) -> Result<i32, String> {
    let number = match value {
        Some(value) => value.parse::<i64>().map_err(|error| {
            format!("numeric argument required: {:?} ({})", value.trim(), error)
        })?,
        None => default,
    };
    Ok(number.rem_euclid(256) as i32)
}

/// Render one trap the way `trap` and `trap -p` print it, so the output can be
/// fed back to the shell.
/// `trap`, through the table both engines share.
fn handle_posix_trap(args: &[String], env: &Env) -> Result<String, TrapError> {
    if let Some(option) = args.first().filter(|first| {
        first.len() > 1 && first.starts_with('-') && !matches!(first.as_str(), "--" | "-p")
    }) {
        return Err(TrapError::Usage(format!("trap: {option}: invalid option")));
    }
    fshell_engine::traps::set(env, args, true).map_err(TrapError::Condition)
}

/// Why `trap` failed: a misused option is a utility error that ends a
/// non-interactive shell; a condition it cannot set only fails the command.
enum TrapError {
    Usage(String),
    Condition(String),
}

/// POSIX `wait [pid|%job ...]`: with no operands wait for every background
/// job and succeed; otherwise the status of the last operand's job, or 127
/// when it is not a job of this shell.
async fn handle_posix_wait(args: &[String], env: &Env) -> Result<i32, PosixError> {
    use fshell_engine::jobs::WaitTarget;
    if args.is_empty() {
        env.job_control.wait_for_all().await;
        return Ok(0);
    }
    let mut last_code = 0;
    for arg in args {
        let target = WaitTarget::parse(arg);
        let waited = match target {
            Some(target) => env.job_control.wait_for(target).await,
            None => None,
        };
        last_code = match (target, waited) {
            (_, Some(code)) => code,
            (Some(WaitTarget::Pid(pid)), None) => {
                report(
                    env,
                    &format!("wait: pid {pid} is not a child of this shell"),
                )
                .await;
                127
            }
            _ => {
                report(env, &format!("wait: {arg}: no such job")).await;
                127
            }
        };
    }
    Ok(last_code)
}

/// A foreground external command's job, for as long as this engine waits for
/// the command itself.
struct PosixForegroundGuard<'a> {
    env: &'a Env,
    job_id: Option<usize>,
    is_interactive: bool,
}

impl<'a> PosixForegroundGuard<'a> {
    fn new(env: &'a Env, pid: Option<i32>, cmd_name: &str, is_interactive: bool) -> Self {
        let job_id = pid.map(|pid| {
            let id = env.job_control.add_process(fshell_engine::jobs::Launch {
                pgid: pid,
                pid,
                command: cmd_name,
                last_stage: true,
                id: None,
                disposition: fshell_engine::jobs::Disposition::Foreground,
            });
            if is_interactive {
                let _ = env.set_foreground_job(Some(id));
            }
            id
        });
        Self {
            env,
            job_id,
            is_interactive,
        }
    }
}

impl<'a> Drop for PosixForegroundGuard<'a> {
    fn drop(&mut self) {
        if let Some(id) = self.job_id {
            let _ = self.env.clear_foreground(id);
            self.env.job_control.forget(id);
        }
        if self.is_interactive {
            #[cfg(unix)]
            unsafe {
                libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                libc::tcsetpgrp(libc::STDIN_FILENO, libc::getpgrp());
                libc::signal(libc::SIGTTOU, libc::SIG_DFL);
            }
        }
    }
}

async fn run_external_command(
    cmd_name: &str,
    args: &[String],
    prefix_assignments: &[(String, String)],
    env: &Env,
    search_path_override: Option<&str>,
) -> Result<i32, PosixError> {
    let preflight_args: Vec<Val> = args
        .iter()
        .map(|argument| Val::String(argument.clone()))
        .collect();
    if let Err(error) = fshell_bridge::preflight_external(cmd_name, &preflight_args, env, None) {
        return Err(PosixError::Engine(EngineError::Generic {
            message: error.message().to_string(),
            span: None,
        }));
    }

    // Resolve against the shell's PATH here rather than letting `execvp` search:
    // the shell variable, not the process environment, is authoritative, and a
    // resolved program lets std launch with `posix_spawn` instead of `fork`.
    let program = if cmd_name.contains('/') {
        cmd_name.to_string()
    } else {
        let search_path = search_path_override.map(str::to_string).or_else(|| {
            prefix_assignments
                .iter()
                .rev()
                .find(|(k, _)| k == "PATH")
                .map(|(_, v)| v.clone())
                .or_else(|| env.vars.read().get("PATH").map(Val::to_text))
        });
        match fshell_engine::resolve_cached_command_path_at(
            cmd_name,
            search_path.as_deref(),
            &env.cwd(),
        ) {
            Some(path) => path,
            None => {
                let missing = fshell_engine::command_not_found(cmd_name, env, None);
                report_diagnostic(env, &missing).await;
                return Ok(127);
            }
        }
    };
    let mut cmd = std::process::Command::new(&program);
    {
        use std::os::unix::process::CommandExt;
        cmd.arg0(cmd_name);
    }
    cmd.args(args);
    if let Err(error) = fshell_bridge::confine_external(cmd_name, &program, env, &mut cmd) {
        return Err(PosixError::Engine(EngineError::Generic {
            message: error.message().to_string(),
            span: None,
        }));
    }
    cmd.current_dir(env.cwd());
    configure_child_environment(&mut cmd, env, prefix_assignments);
    if let Some(path) = search_path_override {
        // `command -p` controls the utility search as well as the environment
        // the utility itself sees.
        cmd.env("PATH", path);
    }

    let is_interactive = enters_job_control(env);
    match spawn_supervised(cmd, env, cmd_name, is_interactive).await {
        Ok(code) => Ok(code),
        Err(SpawnError::Launch(error)) => {
            if error.kind() == std::io::ErrorKind::NotFound {
                let missing = fshell_engine::command_not_found(cmd_name, env, None);
                report_diagnostic(env, &missing).await;
                return Ok(127);
            }
            let (code, reason) = match error.kind() {
                std::io::ErrorKind::PermissionDenied => (126, "Permission denied".to_string()),
                _ => (126, fshell_core::diagnostic::os_message(&error)),
            };
            report(env, &format!("{cmd_name}: {reason}")).await;
            Ok(code)
        }
        Err(SpawnError::Shell(error)) => Err(error),
    }
}

/// Whether a child would run in the foreground of a controlling terminal, so
/// its own process group takes that terminal: the shell has one, and the
/// child's stdin and stdout are the shell's own.
///
/// This decides job control only. A child whose standard streams are
/// redirected is still a foreground child and is still lent a cooked terminal
/// ([`fshell_engine::child_in_foreground`]).
fn enters_job_control(env: &Env) -> bool {
    !env.is_captured
        && unsafe { libc::isatty(libc::STDIN_FILENO) == 1 }
        && fshell_engine::is_stdout_a_tty()
        && matches!(env.descriptor(0), Some(Descriptor::Process(0)))
        && matches!(env.descriptor(1), Some(Descriptor::Process(1)))
}

/// The environment a child starts with: every exported variable with its
/// current shell value, then this command's prefix assignments.
///
/// Membership of the `env` map is the export attribute; the value is the
/// shell variable's, since an assignment to an exported variable updates only
/// the shell value. Unexported variables never reach a child.
fn configure_child_environment(
    cmd: &mut std::process::Command,
    env: &Env,
    prefix_assignments: &[(String, String)],
) {
    let vars = env.vars.read();
    if let Some(Val::Map(exported)) = vars.get("env") {
        cmd.env_clear();
        for (name, inherited) in exported.iter() {
            let value = vars.get(name.as_str()).unwrap_or(inherited);
            // A name exported before it has a value is marked with `Val::Null`;
            // it enters a child's environment only once it has one.
            if matches!(value, Val::Null) {
                continue;
            }
            cmd.env(name.as_str(), value.to_text());
        }
    }
    drop(vars);
    for (k, v) in prefix_assignments {
        cmd.env(k, v);
    }
}

enum SpawnError {
    /// The child could not be started; the caller reports it as a status.
    Launch(std::io::Error),
    /// The shell itself failed (interrupt, descriptor plumbing).
    Shell(PosixError),
}

/// Start `cmd` with this environment's descriptors, register it as the
/// foreground job, and wait for it while serving its in-process descriptors.
async fn spawn_supervised(
    cmd: std::process::Command,
    env: &Env,
    label: &str,
    is_interactive: bool,
) -> Result<i32, SpawnError> {
    let io_error = |error: std::io::Error| {
        SpawnError::Shell(PosixError::Engine(EngineError::IoError {
            message: format!("{label}: {}", fshell_core::diagnostic::os_message(&error)),
            span: None,
        }))
    };
    // The terminal is cooked exactly while this child holds it, and a
    // foreground child may open `/dev/tty` whatever its own standard streams
    // are wired to. Declared before the foreground guard so the shell takes
    // the terminal's process group back first.
    let _terminal = if fshell_engine::child_in_foreground(env) {
        Some(
            fshell_engine::lend_terminal_to_child(env).map_err(|diagnostic| {
                SpawnError::Shell(PosixError::Engine(EngineError::IoError {
                    message: diagnostic.message().to_string(),
                    span: None,
                }))
            })?,
        )
    } else {
        None
    };
    let mut child = launch_supervised(cmd, env, is_interactive, &io_error)?;

    let child_pid = child.id().map(|id| id as i32);
    let _fg_guard = PosixForegroundGuard::new(env, child_pid, label, is_interactive);

    let cancelled = async {
        while !env.pipeline_cancelled() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let status = tokio::select! {
        status = child.wait() => status,
        _ = cancelled => {
            match child_pid {
                Some(pgid) => unsafe {
                    libc::kill(-pgid, libc::SIGINT);
                },
                None => {
                    let _ = child.start_kill();
                }
            }
            let _ = child.wait().await;
            return Err(SpawnError::Shell(PosixError::Interrupted));
        }
    }
    .map_err(io_error)?;

    let code = {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .unwrap_or(127)
    };
    env.set_exit_code(code as i64);
    if code == 130 || env.pipeline_cancelled() {
        env.job_control
            .sigint_pending
            .store(false, std::sync::atomic::Ordering::SeqCst);
        return Err(SpawnError::Shell(PosixError::Interrupted));
    }
    Ok(code)
}

/// Start `cmd` with this environment's descriptors and return the child.
///
/// Launching is separate from waiting so a process substitution's child can
/// exist before the command it serves runs, while its reaping stays off the
/// parent's path.
fn launch_supervised(
    mut cmd: std::process::Command,
    env: &Env,
    is_interactive: bool,
    io_error: &impl Fn(std::io::Error) -> SpawnError,
) -> Result<tokio::process::Child, SpawnError> {
    let child_fds = ChildDescriptors::prepare(&env.descriptors.read().clone()).map_err(io_error)?;
    child_fds.attach(&mut cmd).map_err(io_error)?;
    if is_interactive {
        fshell_engine::job_control::configure_child_launch(&mut cmd, 0, true);
    }

    let mut cmd = tokio::process::Command::from(cmd);
    let spawned = {
        let _launch = fshell_engine::job_control::launch_guard();
        cmd.spawn()
    };
    // The command owns the child's copies of the descriptors; keeping them
    // would hold pipe write ends open past the child.
    drop(cmd);
    spawned.map_err(SpawnError::Launch)
}

/// A process substitution running for the duration of one command.
///
/// The command receives `/dev/fd/N`: N is bound in the shell's descriptor table
/// to the end the command uses, and the child owns the other end. Dropping the
/// guard closes the shell's end, which is what lets the child see end-of-input;
/// the detached task reaps the child.
struct RunningProcessSubstitution {
    env: Env,
    fd: i32,
}

impl Drop for RunningProcessSubstitution {
    fn drop(&mut self) {
        self.env.descriptors.write().close(self.fd);
    }
}

/// Start the child of `<(...)` or `>(...)` and return the pipe end the shell's
/// command uses. The child is a separate process running the subshell in POSIX
/// mode, with the other end on its standard input or output.
pub(crate) fn spawn_process_substitution(
    kind: &ProcessSubstitutionKind,
    subshell: &SubshellCommand,
    env: &Env,
    positional: &[String],
) -> Result<std::fs::File, PosixError> {
    let (read_end, write_end) = descriptors::pipe().map_err(|error| {
        PosixError::Engine(EngineError::IoError {
            message: format!(
                "process substitution: {}",
                fshell_core::diagnostic::os_message(&error)
            ),
            span: None,
        })
    })?;
    let (shell_end, child_end, child_fd) = match kind {
        ProcessSubstitutionKind::Read => (read_end, write_end, 1),
        ProcessSubstitutionKind::Write => (write_end, read_end, 0),
    };
    let cfg = EvalConfig {
        positional: positional.to_vec(),
        errexit: true,
        loops: 0,
    };
    let payload = crate::child::list_payload(&subshell.list, env, &cfg)?;
    let child_env = crate::bridge::fork_env_for_subshell(env).with_isolated_execution();
    child_env
        .descriptors
        .write()
        .set(child_fd, Descriptor::File(std::sync::Arc::new(child_end)));
    let launch = fshell_engine::background::prepare_child(&payload, &child_env)?;
    let mut cmd = std::process::Command::new(&launch.program);
    cmd.args(&launch.args);
    cmd.current_dir(child_env.cwd());
    configure_child_environment(&mut cmd, &child_env, &[]);
    // The child exists before the command it serves runs, so data written to
    // the pipe has a reader. Only reaping is left to the background task.
    let io_error = |error: std::io::Error| {
        SpawnError::Shell(PosixError::Engine(EngineError::IoError {
            message: format!(
                "process substitution: {}",
                fshell_core::diagnostic::os_message(&error)
            ),
            span: None,
        }))
    };
    let mut child =
        launch_supervised(cmd, &child_env, false, &io_error).map_err(|error| match error {
            SpawnError::Launch(error) => PosixError::Engine(EngineError::IoError {
                message: format!(
                    "process substitution: {}",
                    fshell_core::diagnostic::os_message(&error)
                ),
                span: None,
            }),
            SpawnError::Shell(error) => error,
        })?;
    let handoff = launch.handoff;
    tokio::spawn(async move {
        let _ = child.wait().await;
        let _ = std::fs::remove_file(&handoff);
    });
    Ok(shell_end)
}

/// Start `<(...)` or `>(...)` as a word and return the path naming its end.
fn start_process_substitution(
    kind: &ProcessSubstitutionKind,
    subshell: &SubshellCommand,
    env: &Env,
    cfg: &EvalConfig,
    running: &mut Vec<RunningProcessSubstitution>,
) -> Result<String, PosixError> {
    let shell_end = spawn_process_substitution(kind, subshell, env, &cfg.positional)?;
    let fd = env
        .descriptors
        .write()
        .allocate(Descriptor::File(std::sync::Arc::new(shell_end)));
    running.push(RunningProcessSubstitution {
        env: env.clone(),
        fd,
    });
    Ok(format!("/dev/fd/{fd}"))
}

/// Evaluate `payload` in a child `fsh` process (POSIX mode), as a subshell.
///
/// A real process gives the subshell its own PID, signals, umask and `exit`
/// without disturbing the parent, matching POSIX. It starts with this
/// environment's descriptors, exactly as an external command does.
async fn run_child_shell(
    payload: &fshell_engine::background::ChildPayload,
    env: &Env,
    is_interactive: bool,
) -> Result<i32, PosixError> {
    let launch = fshell_engine::background::prepare_child(payload, env)?;
    let mut cmd = std::process::Command::new(&launch.program);
    cmd.args(&launch.args);
    cmd.current_dir(env.cwd());
    configure_child_environment(&mut cmd, env, &[]);
    let result = spawn_supervised(cmd, env, "subshell", is_interactive).await;
    let _ = std::fs::remove_file(&launch.handoff);
    match result {
        Ok(code) => Ok(code),
        Err(SpawnError::Launch(error)) => Err(PosixError::Engine(EngineError::IoError {
            message: format!("subshell: {}", fshell_core::diagnostic::os_message(&error)),
            span: None,
        })),
        Err(SpawnError::Shell(error)) => Err(error),
    }
}

fn eval_test_args(args: &[String], env: &Env) -> Result<bool, String> {
    let clean_args: &[String] = if let Some(last) = args.last()
        && last == "]"
    {
        &args[..args.len() - 1]
    } else {
        args
    };

    match clean_args.len() {
        0 => Ok(false),
        1 => Ok(!clean_args[0].is_empty()),
        2 => {
            if clean_args[0] == "!" {
                Ok(clean_args[1].is_empty())
            } else {
                Ok(eval_unary_primary(&clean_args[0], &clean_args[1], env))
            }
        }
        3 => {
            if is_binary_primary(&clean_args[1]) {
                eval_binary_primary(&clean_args[0], &clean_args[1], &clean_args[2], env)
            } else if clean_args[0] == "!" {
                Ok(!eval_test_args(&clean_args[1..], env)?)
            } else if clean_args[0] == "(" && clean_args[2] == ")" {
                Ok(!clean_args[1].is_empty())
            } else {
                Ok(false)
            }
        }
        4 => {
            if clean_args[0] == "!" {
                Ok(!eval_test_args(&clean_args[1..], env)?)
            } else if clean_args[0] == "(" && clean_args[3] == ")" {
                eval_test_args(&clean_args[1..3], env)
            } else {
                match brush_parser::test_command::parse(clean_args) {
                    Ok(expr) => crate::posix_builtins::test_builtin::eval_test_expr(&expr, env),
                    Err(error) => Err(format!("invalid test expression: {error}")),
                }
            }
        }
        _ => match brush_parser::test_command::parse(clean_args) {
            Ok(expr) => crate::posix_builtins::test_builtin::eval_test_expr(&expr, env),
            Err(error) => Err(format!("invalid test expression: {error}")),
        },
    }
}

fn is_binary_primary(op: &str) -> bool {
    matches!(
        op,
        "=" | "=="
            | "!="
            | "<"
            | ">"
            | "-eq"
            | "-ne"
            | "-lt"
            | "-le"
            | "-gt"
            | "-ge"
            | "-nt"
            | "-ot"
            | "-ef"
    )
}

fn path_access(path: &std::path::Path, mode: libc::c_int) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let c_path = match std::ffi::CString::new(path.as_os_str().as_bytes()) {
        Ok(p) => p,
        Err(_) => return false,
    };
    // SAFETY: c_path is a valid null-terminated string; access only queries permissions.
    unsafe { libc::access(c_path.as_ptr(), mode) == 0 }
}

fn eval_unary_primary(op: &str, val: &str, env: &Env) -> bool {
    let path = || env.resolve_path(val);
    match op {
        "-n" => !val.is_empty(),
        "-z" => val.is_empty(),
        "-e" | "-a" => path().exists(),
        "-f" => path().is_file(),
        "-d" => path().is_dir(),
        "-r" => path_access(&path(), libc::R_OK),
        "-w" => path_access(&path(), libc::W_OK),
        "-x" => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::metadata(path())
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                false
            }
        }
        "-s" => std::fs::metadata(path())
            .map(|m| m.len() > 0)
            .unwrap_or(false),
        "-h" | "-L" => path().is_symlink(),
        _ => false,
    }
}

fn eval_binary_primary(left: &str, op: &str, right: &str, env: &Env) -> Result<bool, String> {
    match op {
        "=" | "==" => Ok(left == right),
        "!=" => Ok(left != right),
        "<" => Ok(left < right),
        ">" => Ok(left > right),
        "-eq" => Ok(parse_test_int(left)? == parse_test_int(right)?),
        "-ne" => Ok(parse_test_int(left)? != parse_test_int(right)?),
        "-lt" => Ok(parse_test_int(left)? < parse_test_int(right)?),
        "-le" => Ok(parse_test_int(left)? <= parse_test_int(right)?),
        "-gt" => Ok(parse_test_int(left)? > parse_test_int(right)?),
        "-ge" => Ok(parse_test_int(left)? >= parse_test_int(right)?),
        "-nt" | "-ot" | "-ef" => Ok(crate::posix_builtins::test_builtin::eval_file_binary(
            op,
            &env.resolve_path(left),
            &env.resolve_path(right),
        )),
        _ => Ok(false),
    }
}

fn parse_test_int(s: &str) -> Result<i64, String> {
    s.trim()
        .parse::<i64>()
        .map_err(|_| format!("{}: integer expression expected", s.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn builtin_output_goes_to_the_current_stdout_binding() {
        use std::io::Read;
        use std::os::fd::{AsRawFd, FromRawFd};
        let (read_fd, write_fd) =
            fshell_engine::create_cloexec_pipe().expect("private output pipe");
        // SAFETY: each fresh pipe descriptor is transferred to exactly one File.
        let mut reader = unsafe { std::fs::File::from_raw_fd(read_fd) };
        let writer = unsafe { std::fs::File::from_raw_fd(write_fd) };
        let env = Env::for_command();
        env.descriptors
            .write()
            .set(1, Descriptor::Process(writer.as_raw_fd()));
        assert_eq!(emit(&env, "echo", "redirected").await.expect("write"), 0);
        assert!(
            writer.metadata().is_ok(),
            "the caller still owns its original descriptor"
        );
        drop(env);
        drop(writer);
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .expect("read redirected bytes");
        assert_eq!(bytes, b"redirected");
    }

    #[tokio::test]
    async fn writing_to_a_closed_stdout_is_the_builtins_failure() {
        let env = Env::for_command();
        env.descriptors.write().close(1);
        let (read_end, write_end) = descriptors::pipe().expect("pipe");
        env.descriptors
            .write()
            .set(2, Descriptor::File(std::sync::Arc::new(write_end)));
        assert_eq!(emit(&env, "echo", "lost").await.expect("status"), 1);
        drop(env);
        assert_eq!(
            descriptors::read_to_end(read_end)
                .await
                .expect("diagnostic"),
            b"echo: write error: Bad file descriptor\n"
        );
    }

    #[tokio::test]
    async fn writing_to_a_pipe_without_readers_ends_like_sigpipe() {
        let env = Env::for_command();
        let (read_end, write_end) = descriptors::pipe().expect("pipe");
        drop(read_end);
        env.descriptors
            .write()
            .set(1, Descriptor::File(std::sync::Arc::new(write_end)));
        assert!(matches!(
            emit(&env, "echo", "lost").await,
            Err(PosixError::Exit(code)) if code == 128 + libc::SIGPIPE
        ));
    }

    #[tokio::test]
    async fn test_posix_while_loop_cancellation() {
        let env = Env::new();
        env.job_control
            .sigint_pending
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let parsed =
            crate::parse_posix_script("while true; do :; done").expect("parse should succeed");
        let result = eval_source_stream(&parsed, &env, &EvalConfig::default(), false).await;
        assert!(matches!(result, Err(EngineError::Interrupted { .. })));
        assert_eq!(env.exit_code(), 130);
    }
}

#[cfg(test)]
mod exit_trap_status {
    use super::*;
    use fshell_engine::traps::{Action, Condition};

    fn shell() -> Env {
        crate::install_engine_hooks();
        Env::for_command()
    }

    fn exit_trap_set(env: &Env) -> bool {
        env.traps.read().contains_key(&Condition::EXIT)
    }

    async fn whole(source: &str, env: &Env) -> Result<i32, EngineError> {
        let parsed = crate::parse_posix_script(source).expect("script");
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            eval_source(&parsed, env, &EvalConfig::default()),
        )
        .await
        .expect("trap deadline")
    }

    #[tokio::test]
    async fn normal_handler_preserves_the_exiting_status_and_is_consumed() {
        let env = shell();
        env.options.write().errexit = false;
        assert_eq!(
            whole("trap 'seen=$?; false' EXIT; exit 23", &env)
                .await
                .expect("exit"),
            23
        );
        assert_eq!(env.vars.read().get("seen"), Some(&Val::String("23".into())));
        assert_eq!(env.exit_code(), 23);
        assert!(!exit_trap_set(&env));
    }

    #[tokio::test]
    async fn handler_exit_overrides_the_original_exit_without_reentry() {
        let env = shell();
        assert_eq!(
            whole("trap 'seen=$?; exit 17; wrong=yes' EXIT; exit 23", &env)
                .await
                .expect("exit"),
            17
        );
        assert_eq!(env.vars.read().get("seen"), Some(&Val::String("23".into())));
        assert_eq!(env.exit_code(), 17);
        assert!(!env.vars.read().contains_key("wrong"));
        assert!(!exit_trap_set(&env));
    }

    #[tokio::test]
    async fn hard_error_handler_observes_failure_and_keeps_the_original_error() {
        let env = shell();
        env.vars.write().remove("env");
        let error = whole("trap 'seen=$?' EXIT; : \"${required:?supply value}\"", &env)
            .await
            .expect_err("hard error");
        assert!(
            matches!(error, EngineError::ParameterExpansion { ref parameter, ref message, span: None } if parameter == "required" && message == "supply value")
        );
        assert_eq!(env.vars.read().get("seen"), Some(&Val::String("1".into())));
        assert_eq!(env.exit_code(), 1);
        assert!(!exit_trap_set(&env));
    }

    #[tokio::test]
    async fn handler_uses_script_arguments_before_the_callers_bindings_are_restored() {
        let env = shell();
        crate::positional::replace(
            &mut env.vars.write(),
            vec![Val::Int(7), Val::String("parent".into())],
        );
        let before = env.vars.read().clone();
        let parsed =
            crate::parse_posix_script("trap 'seen=$1; count=$#' EXIT; exit 23").expect("script");
        let cfg = EvalConfig {
            positional: vec!["script argument".into()],
            ..Default::default()
        };
        let code = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            eval_source(&parsed, &env, &cfg),
        )
        .await
        .expect("deadline")
        .expect("exit");
        assert_eq!(code, 23);
        assert_eq!(
            env.vars.read().get("seen"),
            Some(&Val::String("script argument".into()))
        );
        assert_eq!(env.vars.read().get("count"), Some(&Val::String("1".into())));
        for name in ["@", "#", "1", "2"] {
            assert_eq!(env.vars.read().get(name), before.get(name));
        }
    }

    #[tokio::test]
    async fn dropped_awaiting_handler_restores_the_incoming_status() {
        use std::future::Future;
        use std::task::{Context, Waker};
        let env = shell();
        env.options.write().errexit = false;
        env.set_exit_code(23);
        env.traps.write().insert(
            Condition::EXIT,
            Action::Run {
                source: "false; jobs".into(),
                posix: true,
            },
        );
        let lease = std::sync::Arc::new(std::sync::Mutex::new(None));
        let handler_lease = lease.clone();
        let handler: fshell_engine::BuiltinHandler = std::sync::Arc::new(move |_, _, _, tx, _| {
            *handler_lease.lock().expect("lease") = Some(tx);
            Ok(())
        });
        env.register_builtin("jobs", handler);
        let mut call = Box::pin(fshell_engine::traps::run_exit(&env, 23));
        assert!(
            call.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert!(
            lease.lock().expect("lease").is_some(),
            "handler is actually awaiting EOF"
        );
        assert_eq!(env.exit_code(), 1, "handler has changed the live status");
        drop(call);
        assert_eq!(env.exit_code(), 23);
        assert!(!exit_trap_set(&env));
        let sender = lease.lock().expect("lease").take().expect("held sender");
        assert!(
            sender.is_closed(),
            "dropping the handler also drops its receiver"
        );
    }
}

#[cfg(test)]
mod redirection_ownership {
    use super::*;

    #[tokio::test]
    async fn function_and_group_output_reaches_inherited_files_before_return() {
        let directory = tempfile::tempdir().expect("directory");
        let env = Env::for_command();
        env.set_cwd(directory.path().to_path_buf());
        env.options.write().errexit = false;
        let parsed = crate::parse_posix_script(
            "f() { printf outer; { printf inner; return 19; } > inner; }; f > outer; printf after",
        )
        .expect("script");
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            eval_source_stream(&parsed, &env, &EvalConfig::default(), true),
        )
        .await
        .expect("deadline")
        .expect("evaluation");
        assert_eq!(result, (0, Some(b"after".to_vec())));
        assert_eq!(
            std::fs::read(directory.path().join("outer")).expect("outer"),
            b"outer"
        );
        assert_eq!(
            std::fs::read(directory.path().join("inner")).expect("inner"),
            b"inner"
        );
    }

    #[tokio::test]
    async fn a_compound_redirect_is_undone_after_a_hard_error() {
        let directory = tempfile::tempdir().expect("directory");
        let env = Env::for_command();
        env.set_cwd(directory.path().to_path_buf());
        env.vars.write().remove("env");
        let parsed =
            crate::parse_posix_script("{ printf before; : \"${required:?supply value}\"; } > out")
                .expect("script");
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            eval_compound_list(
                &parsed.program.complete_commands[0],
                &env,
                &EvalConfig::default(),
            ),
        )
        .await
        .expect("deadline")
        .expect_err("hard error");
        assert!(matches!(
            error,
            PosixError::Engine(EngineError::ParameterExpansion { .. })
        ));
        assert!(matches!(env.descriptor(1), Some(Descriptor::Process(1))));
        assert_eq!(
            std::fs::read(directory.path().join("out")).expect("written prefix"),
            b"before"
        );
    }

    #[tokio::test]
    async fn dropping_a_command_awaiting_eof_restores_the_callers_descriptors() {
        use std::future::Future;
        use std::task::{Context, Waker};
        let directory = tempfile::tempdir().expect("directory");
        let env = Env::for_command();
        env.set_cwd(directory.path().to_path_buf());
        env.options.write().errexit = false;
        let lease = std::sync::Arc::new(std::sync::Mutex::new(None));
        let handler_lease = lease.clone();
        let handler: fshell_engine::BuiltinHandler = std::sync::Arc::new(move |_, _, _, tx, _| {
            *handler_lease.lock().expect("lease") = Some(tx);
            Ok(())
        });
        env.register_builtin("jobs", handler);
        let parsed = crate::parse_posix_script("{ printf before; jobs; } > out").expect("script");
        let cfg = EvalConfig::default();
        let mut call = Box::pin(eval_compound_list(
            &parsed.program.complete_commands[0],
            &env,
            &cfg,
        ));
        assert!(
            call.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert!(
            lease.lock().expect("lease").is_some(),
            "actually awaiting EOF"
        );
        assert!(matches!(env.descriptor(1), Some(Descriptor::File(_))));
        drop(call);
        assert!(matches!(env.descriptor(1), Some(Descriptor::Process(1))));
        assert_eq!(
            std::fs::read(directory.path().join("out")).expect("prefix"),
            b"before"
        );
        let sender = lease.lock().expect("lease").take().expect("held sender");
        assert!(sender.is_closed(), "the awaiting receiver is dropped");
    }

    #[tokio::test]
    async fn duplicating_a_closed_descriptor_fails_the_command_only() {
        let env = Env::for_command();
        env.options.write().errexit = false;
        // A command shell inherits every descriptor its caller left open, so pin
        // the number the script closes instead of trusting the test runner's.
        env.descriptors.write().close(9);
        let parsed =
            crate::parse_posix_script("{ echo x >&9; echo status=$?; } 2>&1").expect("script");
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            eval_source_stream(&parsed, &env, &EvalConfig::default(), true),
        )
        .await
        .expect("deadline")
        .expect("evaluation");
        assert_eq!(
            result,
            (0, Some(b"9: Bad file descriptor\nstatus=1\n".to_vec()))
        );
    }
}

#[cfg(test)]
mod capture_transport {
    use super::*;

    async fn capture(source: &str) -> (i32, Option<Vec<u8>>) {
        let env = Env::for_command();
        env.options.write().errexit = false;
        let parsed = crate::parse_posix_script(source).expect("script");
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            eval_source_stream(&parsed, &env, &EvalConfig::default(), true),
        )
        .await
        .expect("capture deadline")
        .expect("capture")
    }

    #[tokio::test]
    async fn exit_and_function_return_preserve_preceding_bytes() {
        assert_eq!(
            capture("printf before; { printf nested; exit 23; }").await,
            (23, Some(b"beforenested".to_vec()))
        );
        assert_eq!(
            capture("f() { printf body; return 19; }; f; printf after").await,
            (0, Some(b"bodyafter".to_vec()))
        );
    }

    #[tokio::test]
    async fn capture_drains_more_chunks_than_the_channel_can_hold() {
        assert_eq!(
            capture("i=0; while [ \"$i\" -lt 100 ]; do printf x; i=$((i+1)); done; exit 7").await,
            (7, Some(vec![b'x'; 100]))
        );
    }

    #[tokio::test]
    async fn conditional_and_loop_condition_output_uses_the_capture_route() {
        assert_eq!(
            capture("if printf condition; true; then printf body; fi").await,
            (0, Some(b"conditionbody".to_vec()))
        );
        assert_eq!(
            capture("i=0; while printf c; [ \"$i\" -lt 2 ]; do printf b; i=$((i+1)); done").await,
            (0, Some(b"cbcbc".to_vec()))
        );
    }
}

#[cfg(test)]
mod argument_iteration {
    use super::*;

    #[tokio::test]
    async fn implicit_for_preserves_live_empty_and_spaced_arguments() {
        let env = Env::for_command();
        let parsed = crate::parse_posix_script(
            "set -- 'a b' '' c; for item; do printf '<%s>' \"$item\"; done",
        )
        .expect("script");
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            eval_source_stream(&parsed, &env, &EvalConfig::default(), true),
        )
        .await
        .expect("loop deadline")
        .expect("loop");
        assert_eq!(result, (0, Some(b"<a b><><c>".to_vec())));
    }

    #[tokio::test]
    async fn implicit_for_snapshots_arguments_before_running_its_body() {
        let env = Env::for_command();
        let parsed = crate::parse_posix_script("set -- a b; for item; do set -- changed; printf '%s' \"$item\"; done; printf '<%s>' \"$1\"").expect("script");
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            eval_source_stream(&parsed, &env, &EvalConfig::default(), true),
        )
        .await
        .expect("loop deadline")
        .expect("loop");
        assert_eq!(result, (0, Some(b"ab<changed>".to_vec())));
    }
}
