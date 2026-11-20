// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Traps: what the shell does when it receives a signal, and when it leaves.
//!
//! Both engines share one table, set by either engine's `trap`. A trapped
//! signal only marks its condition pending; the engines run pending actions
//! between commands, as POSIX asks, so an action never interrupts a command
//! half way. `EXIT` runs once, when the shell process leaves.

use crate::Env;
use fshell_core::{Diagnostic, FxIndexMap, Parser};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// A trap condition: `EXIT`, or a signal by number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Condition(libc::c_int);

impl Condition {
    pub const EXIT: Condition = Condition(0);

    /// The condition `spec` names: `EXIT` or `0`, or a signal's name or number.
    pub fn parse(spec: &str) -> Option<Self> {
        if spec.eq_ignore_ascii_case("EXIT") || spec == "0" {
            return Some(Self::EXIT);
        }
        crate::signals::number(spec)
            .filter(|number| crate::signals::name(*number).is_some())
            .map(Condition)
    }

    pub fn signal(number: libc::c_int) -> Self {
        Condition(number)
    }

    /// The signal, unless this is `EXIT`.
    pub fn number(self) -> Option<libc::c_int> {
        (self.0 != 0).then_some(self.0)
    }

    pub fn name(self) -> &'static str {
        match self.number() {
            None => "EXIT",
            Some(number) => crate::signals::name(number).unwrap_or("?"),
        }
    }
}

/// What a trap does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// `trap '' SIG`: the signal is ignored, by this shell and the commands
    /// it starts.
    Ignore,
    /// Run `source`, written for the POSIX engine or the native one.
    Run { source: String, posix: bool },
}

/// The shell's traps.
pub type Table = FxIndexMap<Condition, Action>;

/// How an action ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished(i32),
    /// It ran `exit` with this status.
    Exit(i32),
}

type ActionFuture = Pin<Box<dyn Future<Output = Result<Outcome, Diagnostic>> + Send>>;
type PosixRunner = Arc<dyn Fn(String, Env) -> ActionFuture + Send + Sync>;
static POSIX_RUNNER: fshell_core::RwLock<Option<PosixRunner>> = fshell_core::RwLock::new(None);

/// Install how a trap action written for the POSIX engine runs.
pub fn register_posix_runner<F, Fut>(runner: F)
where
    F: Fn(String, Env) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Outcome, Diagnostic>> + Send + 'static,
{
    let runner: PosixRunner = Arc::new(move |source, env| Box::pin(runner(source, env)));
    *POSIX_RUNNER.write() = Some(runner);
}

/// The conditions received and not yet run, one bit per signal number.
static PENDING: AtomicU64 = AtomicU64::new(0);
/// An action is running; signals arriving meanwhile wait for the next turn.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The signals the shell listens for, one bit per number.
static LISTENING: AtomicU64 = AtomicU64::new(0);
/// The dispositions `trap ''` replaced, restored when the trap goes.
static REPLACED: fshell_core::Mutex<Vec<(libc::c_int, libc::sigaction)>> =
    fshell_core::Mutex::new(Vec::new());

fn bit(number: libc::c_int) -> u64 {
    u32::try_from(number)
        .ok()
        .filter(|number| *number < 64)
        .map_or(0, |number| 1 << number)
}

/// Whether a trapped signal is waiting for its action.
#[inline]
pub fn pending() -> bool {
    PENDING.load(Ordering::Acquire) != 0
}

/// What became of a signal the shell received.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Its action runs at the next command boundary.
    Queued,
    /// `trap ''` set it aside.
    Ignored,
    /// No trap: the shell's own handling applies.
    Default,
}

/// Take signal `number` as received.
pub fn deliver(env: &Env, number: libc::c_int) -> Delivery {
    match env.traps.read().get(&Condition(number)) {
        Some(Action::Run { .. }) => {
            PENDING.fetch_or(bit(number), Ordering::AcqRel);
            Delivery::Queued
        }
        Some(Action::Ignore) => Delivery::Ignored,
        None => Delivery::Default,
    }
}

/// End the process as signal `number` does when nothing handles it.
pub fn die_by(number: libc::c_int) {
    if crate::signals::terminates_by_default(number) {
        // SAFETY: restoring the default disposition and raising the signal
        // only ends the process, as an unhandled signal would.
        unsafe {
            libc::signal(number, libc::SIG_DFL);
            libc::raise(number);
        }
    }
}

/// Note that the main signal loop already listens for `number`.
pub(crate) fn note_listening(number: libc::c_int) {
    LISTENING.fetch_or(bit(number), Ordering::AcqRel);
}

/// Listen for `number`, delivering it to `env`'s traps, unless the shell
/// already does. A signal nobody traps then keeps its default effect.
fn listen(env: &Env, number: libc::c_int) {
    if LISTENING.fetch_or(bit(number), Ordering::AcqRel) & bit(number) != 0 {
        return;
    }
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut stream) = signal(SignalKind::from_raw(number)) else {
        LISTENING.fetch_and(!bit(number), Ordering::AcqRel);
        return;
    };
    let env = env.clone();
    tokio::spawn(async move {
        while stream.recv().await.is_some() {
            if deliver(&env, number) == Delivery::Default {
                die_by(number);
            }
        }
    });
}

fn ignore(number: libc::c_int) {
    let mut replaced = REPLACED.lock();
    if replaced.iter().any(|(signal, _)| *signal == number) {
        return;
    }
    // SAFETY: `sigaction` with a zeroed action whose handler is SIG_IGN, and
    // a valid out-pointer for the action it replaces.
    unsafe {
        let mut ignore: libc::sigaction = std::mem::zeroed();
        ignore.sa_sigaction = libc::SIG_IGN;
        let mut previous: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(number, &ignore, &mut previous) == 0 {
            replaced.push((number, previous));
        }
    }
}

fn stop_ignoring(number: libc::c_int) {
    let mut replaced = REPLACED.lock();
    if let Some(index) = replaced.iter().position(|(signal, _)| *signal == number) {
        let (_, previous) = replaced.swap_remove(index);
        // SAFETY: restores the action `ignore` saved for this signal.
        unsafe {
            libc::sigaction(number, &previous, std::ptr::null_mut());
        }
    }
}

/// Run `trap` with `args`, from the POSIX engine when `posix` is set. Returns
/// the listing it prints, or the message of an argument it refuses.
pub fn set(env: &Env, args: &[String], posix: bool) -> Result<String, String> {
    let args = match args {
        [first, rest @ ..] if first == "--" => rest,
        args => args,
    };
    match args {
        [] => return Ok(listing(env, None)),
        [flag] if flag == "-p" => return Ok(listing(env, None)),
        [flag, specs @ ..] if flag == "-p" => {
            let conditions = conditions(specs)?;
            return Ok(listing(env, Some(&conditions)));
        }
        _ => {}
    }
    // A lone condition, or a leading unsigned number, resets the conditions
    // named; otherwise the first operand is the action.
    let resets_all = args.len() == 1
        || (!args[0].is_empty() && args[0].bytes().all(|byte| byte.is_ascii_digit()));
    let (action, specs) = if resets_all {
        (None, args)
    } else {
        let action = match args[0].as_str() {
            "-" => None,
            "" => Some(Action::Ignore),
            source => Some(Action::Run {
                source: source.to_string(),
                posix,
            }),
        };
        (action, &args[1..])
    };
    let conditions = conditions(specs)?;
    if let Some(blocked) = conditions
        .iter()
        .find(|condition| matches!(condition.number(), Some(libc::SIGKILL | libc::SIGSTOP)))
    {
        return Err(format!("trap: {} cannot be trapped", blocked.name()));
    }
    let mut table = env.traps.write();
    for condition in conditions {
        let previous = match &action {
            None => table.shift_remove(&condition),
            Some(action) => table.insert(condition, action.clone()),
        };
        let Some(number) = condition.number() else {
            continue;
        };
        // An in-process subshell shares the process; only the shell itself
        // changes how the process takes a signal.
        if env.is_subshell {
            continue;
        }
        match &action {
            Some(Action::Ignore) => ignore(number),
            Some(Action::Run { .. }) => {
                if previous == Some(Action::Ignore) {
                    stop_ignoring(number);
                }
                listen(env, number);
            }
            None => {
                if previous == Some(Action::Ignore) {
                    stop_ignoring(number);
                }
            }
        }
    }
    Ok(String::new())
}

fn conditions(specs: &[String]) -> Result<Vec<Condition>, String> {
    if specs.is_empty() {
        return Err("trap: name the conditions: EXIT, or signals such as INT or TERM".to_string());
    }
    specs
        .iter()
        .map(|spec| {
            Condition::parse(spec).ok_or_else(|| format!("trap: {spec}: not a signal or EXIT"))
        })
        .collect()
}

/// The traps as `trap` prints them, so the output can be run to set them
/// again; only `conditions` when given.
pub fn listing(env: &Env, conditions: Option<&[Condition]>) -> String {
    let table = env.traps.read();
    let mut set: Vec<(&Condition, &Action)> = table
        .iter()
        .filter(|(condition, _)| conditions.is_none_or(|only| only.contains(condition)))
        .collect();
    set.sort_by_key(|(condition, _)| **condition);
    set.into_iter()
        .map(|(condition, action)| {
            let source = match action {
                Action::Ignore => "",
                Action::Run { source, .. } => source,
            };
            format!(
                "trap -- '{}' {}\n",
                source.replace('\'', "'\\''"),
                condition.name()
            )
        })
        .collect()
}

/// Run the actions of the signals received since the last turn, keeping `$?`
/// as it was. Returns the status an action left with through `exit`.
pub async fn run_pending(env: &Env) -> Result<Option<i32>, Diagnostic> {
    if !pending() || RUNNING.swap(true, Ordering::AcqRel) {
        return Ok(None);
    }
    struct Turn;
    impl Drop for Turn {
        fn drop(&mut self) {
            RUNNING.store(false, Ordering::Release);
        }
    }
    let _turn = Turn;
    loop {
        let received = PENDING.swap(0, Ordering::AcqRel);
        if received == 0 {
            return Ok(None);
        }
        for number in (1..64).filter(|number| received & (1u64 << number) != 0) {
            let action = env
                .traps
                .read()
                .get(&Condition(number as libc::c_int))
                .cloned();
            let Some(Action::Run { source, posix }) = action else {
                continue;
            };
            let status = env.exit_code();
            match run_action(&source, posix, env).await? {
                Outcome::Exit(code) => return Ok(Some(code)),
                Outcome::Finished(_) => env.set_exit_code(status),
            }
        }
    }
}

/// The shell is leaving with `code`: run the signals still pending, then the
/// `EXIT` action, which keeps `code` unless it runs `exit`. Returns the status
/// the shell leaves with.
pub async fn run_exit(env: &Env, code: i32) -> i32 {
    let code = match run_pending(env).await {
        Ok(Some(exit)) => exit,
        Ok(None) => code,
        Err(error) => {
            env.render_diagnostic(&error);
            code
        }
    };
    let action = env.traps.write().shift_remove(&Condition::EXIT);
    let Some(Action::Run { source, posix }) = action else {
        return code;
    };
    // The action changes `$?` as it runs; however it ends, even dropped half
    // way, the shell's status is `code` unless the action ran `exit`.
    struct Status<'a> {
        env: &'a Env,
        code: i32,
    }
    impl Drop for Status<'_> {
        fn drop(&mut self) {
            self.env.set_exit_code(i64::from(self.code));
        }
    }
    let mut status = Status { env, code };
    env.set_exit_code(i64::from(code));
    if let Ok(Outcome::Exit(exit)) = run_action(&source, posix, env)
        .await
        .inspect_err(|error| env.render_diagnostic(error))
    {
        status.code = exit;
    }
    status.code
}

async fn run_action(source: &str, posix: bool, env: &Env) -> Result<Outcome, Diagnostic> {
    if posix {
        let runner = POSIX_RUNNER.read().clone();
        return match runner {
            Some(runner) => runner(source.to_string(), env.clone()).await,
            None => Err(Diagnostic::from(
                "trap: the POSIX engine is not available to run this action".to_string(),
            )),
        };
    }
    let parsed = Parser::new(source)
        .with_source(Arc::new(fshell_core::span::SourceFile::eval(source)))
        .parse_statements()
        .map_err(|error| Diagnostic::from(crate::EngineError::from(error)))?;
    // The action's statements check for pending traps themselves.
    match Box::pin(crate::pipeline::run_statements(&parsed, env, Some(source))).await {
        Ok(crate::Flow::Exit(code)) => Ok(Outcome::Exit(code)),
        Ok(_) => Ok(Outcome::Finished(env.exit_code() as i32)),
        Err(error) => {
            env.render_diagnostic(&error);
            Ok(Outcome::Finished(1))
        }
    }
}
