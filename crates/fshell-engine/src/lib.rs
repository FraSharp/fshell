// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![allow(clippy::result_large_err)]
use fshell_capabilities::CapsRegistry;
use fshell_core::diagnostic::{Diagnostic, ErrorCode, ErrorPolicy, PolicyLevel, PolicyLookup};
use fshell_core::{PromptConfig, Stmt, Val};
use fxhash::FxHashMap;
pub mod ast_cache;
pub mod error;
pub mod execution;
pub mod flow;
pub mod keybindings;
pub use error::EngineError;
pub use flow::Flow;

// Optional POSIX handler — registered by the binary crate (fshell) to avoid
// a cyclic dependency fshell-engine -> fshell-posix -> fshell-engine.
use std::future::Future;
use std::pin::Pin;
type PosixFuture =
    Pin<Box<dyn Future<Output = Result<(i32, Option<Vec<u8>>), EngineError>> + Send>>;

/// Runs POSIX source: the named source, positional parameters, the shell, and
/// whether to capture stdout. The source carries its name so a syntax error
/// points at the file it came from.
type PosixHandler = Arc<
    dyn Fn(Arc<fshell_core::span::SourceFile>, Vec<String>, Env, bool) -> PosixFuture + Send + Sync,
>;
static POSIX_HANDLER: fshell_core::RwLock<Option<PosixHandler>> = fshell_core::RwLock::new(None);

pub fn register_posix_handler<F, Fut>(handler: F)
where
    F: Fn(Arc<fshell_core::span::SourceFile>, Vec<String>, Env, bool) -> Fut
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = Result<(i32, Option<Vec<u8>>), EngineError>> + Send + 'static,
{
    let wrapped: PosixHandler = Arc::new(move |source, args, env, capture| {
        Box::pin(handler(source, args, env, capture)) as PosixFuture
    });
    *POSIX_HANDLER.write() = Some(wrapped);
}

pub fn posix_handler() -> Option<PosixHandler> {
    POSIX_HANDLER.read().clone()
}

/// POSIX syntax classification reported by the registered classifier.
///
/// Mirrors `fshell_posix::parser::PosixSyntax` without forcing a dependency:
/// the binary crate registers a converter at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PosixSyntax {
    Complete,
    Incomplete,
    Invalid,
}

type PosixClassifier = Arc<dyn Fn(&str) -> PosixSyntax + Send + Sync>;
static POSIX_CLASSIFIER: fshell_core::RwLock<Option<PosixClassifier>> =
    fshell_core::RwLock::new(None);

/// Register the POSIX syntax classifier (see [`PosixSyntax`]).
pub fn register_posix_classifier<F>(classifier: F)
where
    F: Fn(&str) -> PosixSyntax + Send + Sync + 'static,
{
    *POSIX_CLASSIFIER.write() = Some(Arc::new(classifier));
}

/// Classify `input` as POSIX syntax, if a classifier is registered.
pub fn classify_posix(input: &str) -> Option<PosixSyntax> {
    POSIX_CLASSIFIER.read().as_ref().map(|c| c(input))
}

/// What the POSIX parser made of an input, for an editor to show.
#[derive(Debug, Clone)]
pub struct PosixAnalysis {
    pub syntax: PosixSyntax,
    /// The roles of the words, when the input parsed.
    pub words: Vec<fshell_core::syntax::SyntaxSpan>,
    /// Why the input did not parse: a definite error, or — for an incomplete
    /// prefix — the compound command the end of input left open, when the
    /// parser can name it.
    pub error: Option<fshell_core::diagnostic::Diagnostic>,
}

type PosixAnalyser = Arc<dyn Fn(Arc<fshell_core::span::SourceFile>) -> PosixAnalysis + Send + Sync>;
static POSIX_ANALYSER: fshell_core::RwLock<Option<PosixAnalyser>> = fshell_core::RwLock::new(None);

/// Register the POSIX analyser (see [`PosixAnalysis`]).
pub fn register_posix_analyser<F>(analyser: F)
where
    F: Fn(Arc<fshell_core::span::SourceFile>) -> PosixAnalysis + Send + Sync + 'static,
{
    *POSIX_ANALYSER.write() = Some(Arc::new(analyser));
}

/// Analyse `source` as POSIX shell, if an analyser is registered.
pub fn analyse_posix(source: Arc<fshell_core::span::SourceFile>) -> Option<PosixAnalysis> {
    let analyser = POSIX_ANALYSER.read().clone();
    analyser.map(|analyse| analyse(source))
}
pub mod arithmetic;
pub mod background;
pub mod caps;
pub mod completions;
pub mod frontend;
pub mod line;
pub mod login;
pub mod options;
pub mod prompt_layout;
pub mod settings;
pub mod startup;
pub use completions::{load_completions, save_completions};
pub mod descriptors;
pub mod dispatch;
pub mod editor;
pub mod exe;
mod function;
pub mod hooks;
pub mod job_control;
pub mod json;
pub mod locale;
pub mod multicall;
mod patterns;
pub mod profiler;
pub mod prompt;
pub mod reactive;
pub mod read_input;
pub mod results;
mod row;
pub mod scope;
pub mod signals;
mod standard_input;
pub mod stdio;
pub mod trace;
pub mod traps;

pub use eval::{external_text, record_bytes};
pub use scope::{ConfigTuiHandler, FnDef, FnTable, Frame, LocalScope, TableInspectorHandler};
pub use stdio::{StdioPlan, StdioTarget};
pub mod special_vars;

use fshell_core::RwLock;
use fshell_core::lock::{Condvar, Mutex};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::Notify;
use tokio::sync::mpsc::{Receiver, Sender};
use tokio::sync::watch;

tokio::task_local! {
    pub static IS_TRUSTED_CONTEXT: bool;
}

use std::os::unix::io::RawFd;

/// Read one pipe fd until EOF, echoing everything to the original fd while
/// appending non-alt-screen content to the session log (1 MB cap). Alt-screen
/// mode switches are tracked so TUI apps don't pollute the scrollback log.
#[allow(clippy::too_many_arguments)]
fn spawn_fd_logger(
    read_fd: i32,
    orig_fd: i32,
    mut log_file: std::fs::File,
    log_path: std::path::PathBuf,
    is_writing: Arc<AtomicBool>,
    flush_requested: Arc<AtomicBool>,
    flush_notify: Arc<Condvar>,
    flush_mutex: Arc<Mutex<bool>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        use std::io::Write;
        let mut buf = [0; 4096];
        let mut in_alt_screen = false;
        let mut total_bytes_written = std::fs::metadata(log_path).map(|m| m.len()).unwrap_or(0);
        let max_bytes = 1024 * 1024;
        let mut truncated_notified = false;

        loop {
            is_writing.store(false, Ordering::SeqCst);
            let n =
                unsafe { libc::read(read_fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                break;
            }
            is_writing.store(true, Ordering::SeqCst);
            let bytes = &buf[..n as usize];
            let _ =
                unsafe { libc::write(orig_fd, bytes.as_ptr() as *const libc::c_void, bytes.len()) };

            let mut last_idx = 0;
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                    let mut j = i + 2;
                    while j < bytes.len()
                        && (bytes[j] == b'?'
                            || bytes[j] == b';'
                            || (bytes[j] >= b'0' && bytes[j] <= b'9'))
                    {
                        j += 1;
                    }
                    if j < bytes.len() {
                        let seq = &bytes[i..=j];
                        if seq == b"\x1b[?1049h" || seq == b"\x1b[?47h" {
                            if !in_alt_screen && i > last_idx {
                                if total_bytes_written < max_bytes {
                                    let log_slice = &bytes[last_idx..i];
                                    let to_write = std::cmp::min(
                                        log_slice.len(),
                                        (max_bytes - total_bytes_written) as usize,
                                    );
                                    if to_write > 0 {
                                        let _ = log_file.write_all(&log_slice[..to_write]);
                                        total_bytes_written += to_write as u64;
                                    }
                                }
                                if total_bytes_written >= max_bytes && !truncated_notified {
                                    let _ = log_file.write_all(
                                        b"\n\n--- SESSION LOG TRUNCATED AT 1MB LIMIT ---\n",
                                    );
                                    let _ = log_file.flush();
                                    truncated_notified = true;
                                }
                            }
                            in_alt_screen = true;
                            last_idx = j + 1;
                        } else if seq == b"\x1b[?1049l" || seq == b"\x1b[?47l" {
                            in_alt_screen = false;
                            last_idx = j + 1;
                        }
                        i = j;
                    }
                }
                i += 1;
            }

            if !in_alt_screen && bytes.len() > last_idx {
                if total_bytes_written < max_bytes {
                    let log_slice = &bytes[last_idx..];
                    let to_write =
                        std::cmp::min(log_slice.len(), (max_bytes - total_bytes_written) as usize);
                    if to_write > 0 {
                        let _ = log_file.write_all(&log_slice[..to_write]);
                        total_bytes_written += to_write as u64;
                    }
                }
                if total_bytes_written >= max_bytes && !truncated_notified {
                    let _ = log_file.write_all(b"\n\n--- SESSION LOG TRUNCATED AT 1MB LIMIT ---\n");
                    let _ = log_file.flush();
                    truncated_notified = true;
                }
            }
            let _ = log_file.flush();

            if flush_requested.load(Ordering::Relaxed) {
                let _guard = flush_mutex.lock();
                flush_notify.notify_all();
            }
        }
        is_writing.store(false, Ordering::SeqCst);
        if flush_requested.load(Ordering::Relaxed) {
            let _guard = flush_mutex.lock();
            flush_notify.notify_all();
        }
    })
}

pub struct SessionLogger {
    orig_stdout: RawFd,
    orig_stderr: RawFd,
    pipe_stdout_r: RawFd,
    pipe_stderr_r: RawFd,
    pipe_stdout_w: RawFd,
    pipe_stderr_w: RawFd,
    is_redirected: AtomicBool,
    is_writing_stdout: Arc<AtomicBool>,
    is_writing_stderr: Arc<AtomicBool>,
    flush_requested: Arc<AtomicBool>,
    flush_notify: Arc<Condvar>,
    flush_mutex: Arc<Mutex<bool>>,
    stdout_thread: Option<std::thread::JoinHandle<()>>,
    stderr_thread: Option<std::thread::JoinHandle<()>>,
}

/// Create an OS pipe with CLOEXEC flag set on both read and write ends.
/// Uses `pipe2(2)` with `O_CLOEXEC` on Linux, and `pipe(2)` + `fcntl(FD_CLOEXEC)` on macOS/BSD.
pub fn create_cloexec_pipe() -> std::io::Result<(std::os::unix::io::RawFd, std::os::unix::io::RawFd)>
{
    let mut fds = [0; 2];
    #[cfg(target_os = "linux")]
    unsafe {
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _launch = job_control::launch_guard();
    #[cfg(not(target_os = "linux"))]
    unsafe {
        if libc::pipe(fds.as_mut_ptr()) < 0 {
            return Err(std::io::Error::last_os_error());
        }
        libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
    }
    Ok((fds[0], fds[1]))
}

impl SessionLogger {
    pub fn new(log_path: std::path::PathBuf) -> Result<Self, std::io::Error> {
        let orig_stdout = unsafe { libc::dup(1) };
        let orig_stderr = unsafe { libc::dup(2) };
        if orig_stdout < 0 || orig_stderr < 0 {
            return Err(std::io::Error::last_os_error());
        }

        let (pipe_stdout_read, pipe_stdout_write) = match create_cloexec_pipe() {
            Ok(p) => p,
            Err(e) => {
                unsafe {
                    libc::close(orig_stdout);
                    libc::close(orig_stderr);
                }
                return Err(e);
            }
        };

        let (pipe_stderr_read, pipe_stderr_write) = match create_cloexec_pipe() {
            Ok(p) => p,
            Err(e) => {
                unsafe {
                    libc::close(orig_stdout);
                    libc::close(orig_stderr);
                    libc::close(pipe_stdout_read);
                    libc::close(pipe_stdout_write);
                }
                return Err(e);
            }
        };

        let pipe_stdout = [pipe_stdout_read, pipe_stdout_write];
        let pipe_stderr = [pipe_stderr_read, pipe_stderr_write];

        let is_writing_stdout = Arc::new(AtomicBool::new(false));
        let is_writing_stderr = Arc::new(AtomicBool::new(false));
        let flush_requested = Arc::new(AtomicBool::new(false));
        let flush_notify = Arc::new(Condvar::new());
        let flush_mutex = Arc::new(Mutex::new(false));

        let log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)?;

        let log_file_stderr = log_file.try_clone()?;

        // Reader threads: one per stream, sharing the alt-screen-aware logger body.
        let stdout_thread = spawn_fd_logger(
            pipe_stdout[0],
            orig_stdout,
            log_file,
            log_path.clone(),
            is_writing_stdout.clone(),
            flush_requested.clone(),
            flush_notify.clone(),
            flush_mutex.clone(),
        );

        let stderr_thread = spawn_fd_logger(
            pipe_stderr[0],
            orig_stderr,
            log_file_stderr,
            log_path.clone(),
            is_writing_stderr.clone(),
            flush_requested.clone(),
            flush_notify.clone(),
            flush_mutex.clone(),
        );

        Ok(Self {
            orig_stdout,
            orig_stderr,
            pipe_stdout_r: pipe_stdout[0],
            pipe_stderr_r: pipe_stderr[0],
            pipe_stdout_w: pipe_stdout[1],
            pipe_stderr_w: pipe_stderr[1],
            is_redirected: AtomicBool::new(false),
            is_writing_stdout,
            is_writing_stderr,
            flush_requested,
            flush_notify,
            flush_mutex,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
        })
    }

    pub fn redirect(&self) {
        if !self.is_redirected.swap(true, Ordering::SeqCst) {
            unsafe {
                libc::dup2(self.pipe_stdout_w, 1);
                libc::dup2(self.pipe_stderr_w, 2);
            }
        }
    }

    pub fn restore(&self) {
        if self.is_redirected.swap(false, Ordering::SeqCst) {
            unsafe {
                libc::dup2(self.orig_stdout, 1);
                libc::dup2(self.orig_stderr, 2);
            }
        }
    }

    pub fn flush(&self) {
        self.flush_requested.store(true, Ordering::SeqCst);
        loop {
            let mut pending = 0;
            unsafe {
                libc::ioctl(self.pipe_stdout_r, libc::FIONREAD, &mut pending);
            }
            if pending == 0 && !self.is_writing_stdout.load(Ordering::SeqCst) {
                break;
            }
            {
                let mut guard = self.flush_mutex.lock();
                let _ = self
                    .flush_notify
                    .wait_for(&mut guard, std::time::Duration::from_millis(1));
            }
        }
        loop {
            let mut pending = 0;
            unsafe {
                libc::ioctl(self.pipe_stderr_r, libc::FIONREAD, &mut pending);
            }
            if pending == 0 && !self.is_writing_stderr.load(Ordering::SeqCst) {
                break;
            }
            {
                let mut guard = self.flush_mutex.lock();
                let _ = self
                    .flush_notify
                    .wait_for(&mut guard, std::time::Duration::from_millis(1));
            }
        }
        self.flush_requested.store(false, Ordering::SeqCst);
    }
}

impl Drop for SessionLogger {
    fn drop(&mut self) {
        self.restore();
        unsafe {
            libc::close(self.pipe_stdout_w);
            libc::close(self.pipe_stderr_w);
        }
        if let Some(h) = self.stdout_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
        unsafe {
            libc::close(self.orig_stdout);
            libc::close(self.orig_stderr);
            libc::close(self.pipe_stdout_r);
            libc::close(self.pipe_stderr_r);
        }
    }
}

pub static SESSION_LOGGER: Mutex<Option<SessionLogger>> = Mutex::new(None);

pub fn shutdown_session_logging() {
    let mut guard = SESSION_LOGGER.lock();
    *guard = None;
}

extern "C" fn cleanup_on_exit() {
    shutdown_session_logging();
}

pub fn init_session_logger(log_path: PathBuf) {
    if std::env::var("FSH_SESSION_LOG").as_deref() == Ok("1") {
        match SessionLogger::new(log_path) {
            Ok(logger) => {
                let mut guard = SESSION_LOGGER.lock();
                *guard = Some(logger);
                unsafe {
                    libc::atexit(cleanup_on_exit);
                }
            }
            Err(e) => {
                eprintln!("Failed to initialize session logger: {e}");
            }
        }
    }
}

pub fn suspend_session_logging() {
    let guard = SESSION_LOGGER.lock();
    if let Some(logger) = guard.as_ref() {
        logger.flush();
        logger.restore();
    }
}

pub fn resume_session_logging() {
    let guard = SESSION_LOGGER.lock();
    if let Some(logger) = guard.as_ref() {
        logger.redirect();
    }
}

pub fn is_session_logging_active() -> bool {
    let guard = SESSION_LOGGER.lock();
    if let Some(logger) = guard.as_ref() {
        logger.is_redirected.load(Ordering::SeqCst)
    } else {
        false
    }
}

pub fn is_stdout_a_tty() -> bool {
    use std::io::IsTerminal;
    let guard = SESSION_LOGGER.lock();
    if let Some(logger) = guard.as_ref() {
        return unsafe { libc::isatty(logger.orig_stdout) != 0 };
    }
    std::io::stdout().is_terminal()
}

pub fn is_stderr_a_tty() -> bool {
    use std::io::IsTerminal;
    let guard = SESSION_LOGGER.lock();
    if let Some(logger) = guard.as_ref() {
        return unsafe { libc::isatty(logger.orig_stderr) != 0 };
    }
    std::io::stderr().is_terminal()
}

pub fn is_interactive_terminal() -> bool {
    (unsafe { libc::isatty(libc::STDIN_FILENO) == 1 }) && is_stdout_a_tty()
}

/// Whether `TERM` names a terminal that can be driven with raw input and
/// cursor addressing. A dumb terminal (an Emacs shell buffer, for one) cannot,
/// and an unset `TERM` names nothing. Callers still check that there is a tty.
pub fn term_supports_ui() -> bool {
    std::env::var("TERM").is_ok_and(|term| !term.is_empty() && term != "dumb")
}

/// Returns the original (pre-redirect) stdout file descriptor, if the session
/// logger is active. This is the real terminal fd, not the logging pipe.
pub fn orig_stdout_fd() -> Option<std::os::unix::io::RawFd> {
    let guard = SESSION_LOGGER.lock();
    guard.as_ref().map(|l| l.orig_stdout)
}

/// Returns the original (pre-redirect) stderr file descriptor, if the session
/// logger is active. This is the real terminal fd, not the logging pipe.
pub fn orig_stderr_fd() -> Option<std::os::unix::io::RawFd> {
    let guard = SESSION_LOGGER.lock();
    guard.as_ref().map(|l| l.orig_stderr)
}

/// The shell's terminal, cooked while something else needs it: a child process
/// that owns it, or the image replacing the shell.
///
/// Dropping it gives the terminal back: cooked while the guard lives, raw again
/// when the last loan ends. A loan to a child is traced as `terminal.handover`,
/// a span whose duration is the time the child held the terminal.
#[must_use = "the loan ends when the guard drops"]
pub struct TerminalLoan {
    loan: Option<fshell_tty::session::TerminalLoan>,
    span: Option<crate::trace::TraceSpan>,
}

impl Drop for TerminalLoan {
    fn drop(&mut self) {
        // Give the terminal back before the span records, so its duration
        // covers the whole time the child had it.
        self.loan = None;
        if let Some(span) = self.span.take() {
            span.finish(crate::trace::SpanOutcome::Ok);
        }
    }
}

/// A child spawned from this environment runs in the foreground of the shell,
/// so it may be handed the terminal: it may open `/dev/tty` whatever its own
/// standard streams are wired to.
///
/// A captured command (`$(...)`, a reactive cell, a background task) is not
/// one: its output is not the terminal's. A background job runs as a child
/// `fsh` with an environment of its own, so it never asks through this one.
pub fn child_in_foreground(env: &Env) -> bool {
    !env.is_captured
}

/// Hand the terminal to the child about to be spawned, for as long as the
/// returned guard lives.
///
/// A no-op, and untraced, when the shell does not hold the terminal raw: a
/// script, a captured command, or a child spawned while another already holds
/// the loan. Failing to cook the terminal is an error rather than a child that
/// silently receives a raw one.
pub fn lend_terminal_to_child(env: &Env) -> Result<TerminalLoan, Diagnostic> {
    let loan = match fshell_tty::session::lend_to_child() {
        Ok(loan) => loan,
        Err(error) => {
            return Err(Diagnostic::from_io(
                "cannot hand the terminal to a child",
                &error,
            ));
        }
    };
    let Some(loan) = loan else {
        return Ok(TerminalLoan {
            loan: None,
            span: None,
        });
    };
    let span = env.trace.span(
        env.trace_context,
        "terminal.handover",
        env.trace_mode,
        serde_json::Map::new(),
    );
    Ok(TerminalLoan {
        loan: Some(loan),
        span,
    })
}

/// Cook the terminal for an image that replaces this one (`exec`, `reload
/// --full`).
///
/// The successor inherits the termios, so it must start cooked: a program that
/// saves the terminal as its baseline would otherwise leave the host terminal
/// echo-less after it exits. The guard restores the session's raw state if the
/// image is not replaced after all.
pub fn cook_terminal_for_exec() -> Result<TerminalLoan, Diagnostic> {
    match fshell_tty::session::lend_to_child() {
        Ok(loan) => Ok(TerminalLoan { loan, span: None }),
        Err(error) => Err(Diagnostic::from_io(
            "cannot prepare the terminal for the replacement process",
            &error,
        )),
    }
}

/// Cooked line discipline for an in-process reader (`read`, a prompt), held
/// for as long as the guard lives.
pub fn cook_terminal_for_reading() -> std::io::Result<fshell_tty::session::CookedReading> {
    fshell_tty::session::cook_for_reading()
}

/// Raw input for an in-process key reader (`read -s`), held for as long as the
/// guard lives.
pub fn raw_terminal_for_reading() -> std::io::Result<fshell_tty::session::RawReading> {
    fshell_tty::session::raw_for_reading()
}
// Lock ordering enforcement — see docs/LOCK-ORDERING.md
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[cfg(debug_assertions)]
#[allow(dead_code)]
pub(crate) enum LockLevel {
    Caps = 1,
    Vars = 2,
    Fns = 3,
    Jobs = 4,
    Reactive = 5,
    Caches = 6,
    Tracked = 7,
    Options = 8,
}

#[cfg(debug_assertions)]
impl LockLevel {
    fn name(self) -> &'static str {
        match self {
            LockLevel::Caps => "caps",
            LockLevel::Vars => "vars",
            LockLevel::Fns => "fns",
            LockLevel::Jobs => "jobs",
            LockLevel::Reactive => "reactive",
            LockLevel::Caches => "caches",
            LockLevel::Tracked => "tracked",
            LockLevel::Options => "options",
        }
    }
}

#[cfg(debug_assertions)]
thread_local! {
    static LOCK_STACK: std::cell::RefCell<Vec<LockLevel>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(debug_assertions)]
#[track_caller]
pub(crate) fn check_lock_order(level: LockLevel) {
    let loc = std::panic::Location::caller();
    LOCK_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        if let Some(&last) = stack.last() {
            assert!(
                level >= last,
                "Lock ordering violation at {loc}:\n  \
                 trying to acquire '{name}' (level {level:?}) after '{last_name}' (level {last:?}).\n  \
                 Order must be: \
                 caps(1) < vars(2) < fns(3) < jobs(4) < reactive(5) < caches(6) < tracked(7) < options(8)",
                name = level.name(),
                last_name = last.name(),
            );
        }
        stack.push(level);
    });
}

pub struct LockGuard<T> {
    pub inner: T,
}

impl<T> std::ops::Deref for LockGuard<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T> std::ops::DerefMut for LockGuard<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

#[cfg(not(debug_assertions))]
impl<T> Drop for LockGuard<T> {
    fn drop(&mut self) {}
}

#[cfg(debug_assertions)]
impl<T> Drop for LockGuard<T> {
    fn drop(&mut self) {
        LOCK_STACK.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

macro_rules! lock_ordered {
    ($expr:expr, $level:expr) => {{
        #[cfg(debug_assertions)]
        $crate::check_lock_order($level);
        $crate::LockGuard { inner: $expr }
    }};
}

macro_rules! lock_caps {
    ($expr:expr) => {
        lock_ordered!($expr, $crate::LockLevel::Caps)
    };
}

macro_rules! lock_vars {
    ($expr:expr) => {
        lock_ordered!($expr, $crate::LockLevel::Vars)
    };
}

macro_rules! lock_fns {
    ($expr:expr) => {
        lock_ordered!($expr, $crate::LockLevel::Fns)
    };
}

macro_rules! lock_jobs {
    ($expr:expr) => {
        lock_ordered!($expr, $crate::LockLevel::Jobs)
    };
}

macro_rules! lock_reactive {
    ($expr:expr) => {
        lock_ordered!($expr, $crate::LockLevel::Reactive)
    };
}

#[allow(unused_macros)]
macro_rules! lock_caches {
    ($expr:expr) => {
        lock_ordered!($expr, $crate::LockLevel::Caches)
    };
}

#[derive(Debug, Clone)]
pub enum StderrPayload {
    /// Command stderr text that gains a record newline when it lacks one.
    Text(String),
    /// Subprocess stderr bytes: chunks may split UTF-8 and carry no
    /// newline convention.
    Bytes(bytes::Bytes),
}

/// What a stage emits besides data.
///
/// stderr and diagnostics share this channel so a destination sees them in
/// the order they were emitted, and a redirection decides presentation
/// without deciding whether the stage failed.
#[derive(Debug, Clone)]
pub enum ControlPayload {
    Stderr(StderrPayload),
    Diagnostic(fshell_core::diagnostic::Diagnostic),
}

#[derive(Debug, Clone)]
pub enum PipelinePayload {
    /// Native structured value stream (fsh typed pipelines).
    Data(Arc<Val>),
    /// Raw unformatted byte stream (POSIX tools, binary streams).
    Bytes(bytes::Bytes),
    /// stderr content or a diagnostic, in band with the data stream.
    Control(ControlPayload),
}

impl PipelinePayload {
    pub fn stderr_text(text: impl Into<String>) -> Self {
        PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Text(text.into())))
    }

    pub fn stderr_bytes(bytes: impl Into<bytes::Bytes>) -> Self {
        PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Bytes(bytes.into())))
    }

    pub fn diagnostic(diagnostic: impl Into<fshell_core::diagnostic::Diagnostic>) -> Self {
        PipelinePayload::Control(ControlPayload::Diagnostic(diagnostic.into()))
    }

    /// Convert any payload to its textual representation for display.
    pub fn to_text(&self) -> String {
        match self {
            PipelinePayload::Data(v) => v.to_text(),
            PipelinePayload::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Text(text))) => {
                text.clone()
            }
            PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Bytes(bytes))) => {
                String::from_utf8_lossy(bytes).into_owned()
            }
            PipelinePayload::Control(ControlPayload::Diagnostic(diagnostic)) => {
                diagnostic.message().to_string()
            }
        }
    }
}

pub type PipeStream = Receiver<PipelinePayload>;
/// The sending half of a pipeline stage's stream.
///
/// A sender may carry the span of the stage it belongs to. A diagnostic sent
/// through it without a location of its own is located there, so a failure
/// reported by any command, builtin or external, points at the command that
/// failed.
#[derive(Clone, Debug)]
pub struct PipeSender {
    inner: Sender<PipelinePayload>,
    span: Option<fshell_core::span::Span>,
}

impl PipeSender {
    /// This sender, locating its unlocated diagnostics at `span`.
    #[must_use]
    pub fn at(mut self, span: &fshell_core::span::Span) -> Self {
        if span.source().is_some() {
            self.span = Some(span.clone());
        }
        self
    }

    fn locate(&self, payload: PipelinePayload) -> PipelinePayload {
        match payload {
            PipelinePayload::Control(ControlPayload::Diagnostic(diag)) if self.span.is_some() => {
                PipelinePayload::Control(ControlPayload::Diagnostic(eval::with_diagnostic_span(
                    diag,
                    self.span.clone(),
                )))
            }
            payload => payload,
        }
    }

    pub async fn send(
        &self,
        payload: PipelinePayload,
    ) -> Result<(), tokio::sync::mpsc::error::SendError<PipelinePayload>> {
        self.inner.send(self.locate(payload)).await
    }

    pub fn try_send(
        &self,
        payload: PipelinePayload,
    ) -> Result<(), tokio::sync::mpsc::error::TrySendError<PipelinePayload>> {
        self.inner.try_send(self.locate(payload))
    }

    pub fn blocking_send(
        &self,
        payload: PipelinePayload,
    ) -> Result<(), tokio::sync::mpsc::error::SendError<PipelinePayload>> {
        self.inner.blocking_send(self.locate(payload))
    }
}

impl std::ops::Deref for PipeSender {
    type Target = Sender<PipelinePayload>;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl From<Sender<PipelinePayload>> for PipeSender {
    fn from(inner: Sender<PipelinePayload>) -> Self {
        Self { inner, span: None }
    }
}

/// A pipeline stream: the sender a stage writes to and the receiver the next
/// one reads.
pub fn pipe_channel(capacity: usize) -> (PipeSender, PipeStream) {
    let (tx, rx) = tokio::sync::mpsc::channel(capacity);
    (tx.into(), rx)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapPromptResponse {
    GrantOnce,
    GrantAlways,
    Deny,
}

pub struct CapPromptRequest {
    pub cmd_name: String,
    pub action: CapAction,
    pub response_tx: std::sync::mpsc::Sender<CapPromptResponse>,
}

/// Answers a cell's declaration once its first evaluation is done.
pub type CellReady = tokio::sync::oneshot::Sender<Result<(), Diagnostic>>;

#[derive(Debug)]
pub enum ReactiveEvent {
    TriggerCell(String),
    RegisterCell {
        name: String,
        pipeline: fshell_core::Pipeline,
        tx: watch::Sender<Arc<Vec<Val>>>,
        ready: CellReady,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SuggestionMode {
    Blocking,
    #[default]
    Deferred,
}

#[derive(Debug, Clone)]
pub struct PendingSuggestion {
    pub command_line: String,
}

/// Named shell options that control fshell behavior. They are set with
/// `setopt`, `unsetopt` and `config set`, and an interactive shell starts from
/// the ones saved in `settings.toml` ([`settings`]).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ShellOptions {
    pub autocd: bool,
    pub pipefail: bool,
    pub notify: bool,
    pub status_bar: bool,
    /// Print the welcome banner when an interactive shell starts.
    #[serde(default = "welcome_default")]
    pub welcome: bool,
    pub notify_threshold: u64,
    pub json_auto_parse: bool,
    pub sandbox_mode: String,
    pub error_format: fshell_render::RenderFormat,
    pub error_color: fshell_render::ColorChoice,
    /// Draw diagnostic frames with ASCII instead of Unicode box characters.
    pub ascii: bool,
    /// The configured level of each advisory code.
    #[serde(default)]
    pub error_policy: ErrorPolicy,
    pub did_you_mean: bool,
    /// Expand command-position aliases in the line editor as the word
    /// terminator is typed (`gco ` -> `git checkout `).
    pub expand_aliases: bool,
    pub suggestion_mode: SuggestionMode,
    pub stderr_max_bytes: usize,
    pub sort_max_items: usize,
    pub pipeline_channel_size: usize,
    pub errexit: bool,
    pub nounset: bool,
    pub nullglob: bool,
    /// `**` matches across directory separators.
    #[serde(default)]
    pub globstar: bool,
    #[serde(default)]
    pub noglob: bool,
    pub nocaseglob: bool,
    pub noclobber: bool,
    pub noexec: bool,
    pub xtrace: bool,
    pub verbose: bool,
    /// POSIX `set -a`: every variable assigned is also exported.
    #[serde(default)]
    pub allexport: bool,
    pub ignoreeof: bool,
    pub autopushd: bool,
    pub histignoredups: bool,
    pub cdable_vars: bool,
    pub quiet_aliases: bool,
    pub clear_on_reload: String,
    pub session_restore: String,
    pub theme: String,
    pub disabled_builtins: Vec<String>,
    pub command_binaries: std::collections::HashMap<String, String>,
    /// Host shell rc files an interactive shell sources at startup.
    #[serde(default)]
    pub host_rc: Vec<String>,
    pub confirm_destructive: bool,
    pub sandbox_all: bool,
    /// How to choose between the native and POSIX engines.
    #[serde(default)]
    pub interp_mode: frontend::InterpMode,
    /// The shell is reading commands from a person at a terminal (POSIX
    /// `-i`). Set by the REPL; never carried to a child shell, which is not
    /// interactive whatever its parent was.
    #[serde(skip)]
    pub interactive: bool,
}

fn welcome_default() -> bool {
    true
}

impl Default for ShellOptions {
    fn default() -> Self {
        Self {
            autocd: true,
            pipefail: false,
            notify: false,
            status_bar: matches!(
                std::env::var("FSH_STATUS_BAR").as_deref(),
                Ok("1") | Ok("true") | Ok("yes") | Ok("ON") | Ok("on")
            ),
            welcome: true,
            notify_threshold: 10,
            json_auto_parse: true,
            sandbox_mode: "prompt".into(),
            error_format: fshell_render::RenderFormat::Auto,
            error_color: fshell_render::ColorChoice::Auto,
            ascii: false,
            error_policy: ErrorPolicy::default(),
            did_you_mean: true,
            expand_aliases: true,
            suggestion_mode: SuggestionMode::default(),
            stderr_max_bytes: 1_048_576,
            sort_max_items: 100_000,
            pipeline_channel_size: 100,
            errexit: false,
            nounset: true,
            nullglob: false,
            globstar: false,
            noglob: false,
            nocaseglob: false,
            noclobber: false,
            noexec: false,
            xtrace: false,
            verbose: false,
            allexport: false,
            ignoreeof: false,
            autopushd: false,
            histignoredups: false,
            cdable_vars: false,
            quiet_aliases: false,
            clear_on_reload: "ask".into(),
            session_restore: "none".into(),
            theme: "default".into(),
            disabled_builtins: Vec::new(),
            command_binaries: std::collections::HashMap::new(),
            host_rc: Vec::new(),
            confirm_destructive: true,
            sandbox_all: false,
            interp_mode: frontend::InterpMode::default(),
            interactive: false,
        }
    }
}

macro_rules! shell_bool_options {
    ( $( $field:ident ),* $(,)? ) => {
        impl ShellOptions {
            pub fn for_each_bool<F>(&self, mut f: F)
            where
                F: FnMut(&'static str, &bool),
            {
                $( f(stringify!($field), &self.$field); )*
            }

            pub fn bool_keys() -> &'static [&'static str] {
                &[ $( stringify!($field) ),* ]
            }

            pub fn get_bool(&self, key: &str) -> Option<bool> {
                match key {
                    $( stringify!($field) => Some(self.$field), )*
                    _ => None,
                }
            }

            pub fn set_bool(&mut self, key: &str, value: bool) -> Result<(), String> {
                match key {
                    $( stringify!($field) => { self.$field = value; Ok(()) } )*
                    _ => Err(format!("unknown option: {key}")),
                }
            }
        }
    };
}

shell_bool_options! {
    autocd,
    pipefail,
    notify,
    status_bar,
    welcome,
    json_auto_parse,
    ascii,
    did_you_mean,
    expand_aliases,
    errexit,
    nounset,
    nullglob,
    globstar,
    noglob,
    nocaseglob,
    noclobber,
    noexec,
    xtrace,
    verbose,
    ignoreeof,
    autopushd,
    histignoredups,
    cdable_vars,
    quiet_aliases,
    confirm_destructive,
    sandbox_all,
}

macro_rules! shell_count_options {
    ( $( $field:ident : $min:literal ..= $max:literal ),* $(,)? ) => {
        // The fields differ in width; every value is carried as u64.
        #[allow(clippy::unnecessary_cast)]
        impl ShellOptions {
            pub fn for_each_count<F>(&self, mut f: F)
            where
                F: FnMut(&'static str, u64),
            {
                $( f(stringify!($field), self.$field as u64); )*
            }

            pub fn count_keys() -> &'static [&'static str] {
                &[ $( stringify!($field) ),* ]
            }

            pub fn get_count(&self, key: &str) -> Option<u64> {
                match key {
                    $( stringify!($field) => Some(self.$field as u64), )*
                    _ => None,
                }
            }

            /// The values a numeric option accepts.
            pub fn count_range(key: &str) -> Option<std::ops::RangeInclusive<u64>> {
                match key {
                    $( stringify!($field) => Some($min..=$max), )*
                    _ => None,
                }
            }

            pub fn set_count(&mut self, key: &str, value: i64) -> Result<(), String> {
                match key {
                    $( stringify!($field) => {
                        if !($min..=$max).contains(&value) {
                            return Err(format!("{key} must be between {} and {}", $min, $max));
                        }
                        self.$field = value as _;
                        Ok(())
                    } )*
                    _ => Err(format!("unknown option: {key}")),
                }
            }
        }
    };
}

shell_count_options! {
    pipeline_channel_size: 1..=100_000,
    notify_threshold: 1..=3600,
    stderr_max_bytes: 1024..=104_857_600,
    sort_max_items: 100..=10_000_000,
}

/// Evaluation environment tracking scopes, capabilities, and reactive cells.
///
/// ### Lock Acquisition Hierarchy (Deadlock Prevention)
/// When acquiring multiple locks concurrently, they MUST be acquired in this strict order:
/// 1. `caps` (CapsRegistry)
/// 2. `vars` (variables)
/// 3. `fns` (functions)
/// 4. `jobs`
/// 5. `reactive_cells` / `reactive_pipelines` / `reactive_deps`
/// 6. `tracking` (the reads of one reactive cell's evaluation)
/// 7. `options` (ShellOptions — read-mostly, lowest priority)

#[derive(Clone, Debug)]
pub struct ChatConfig {
    pub provider_override: Option<String>,
    pub model_override: Option<String>,
}

/// The pipeline ledger slot one `Env` records into.
///
/// Set on the per-stage clones a pipeline spawns, which is why a nested pipeline
/// — a command substitution inside a stage, say — cannot disturb the enclosing
/// pipeline's slots: the stages of each pipeline carry their own.
#[derive(Clone)]
pub(crate) struct StageSlot {
    outcomes: Arc<execution::PipelineOutcomes>,
    slot: execution::Slot,
    stop: Option<tokio::sync::watch::Receiver<bool>>,
    downstream_input: InputPreference,
}

impl StageSlot {
    pub(crate) fn new(outcomes: Arc<execution::PipelineOutcomes>, slot: execution::Slot) -> Self {
        Self {
            outcomes,
            slot,
            stop: None,
            downstream_input: InputPreference::Records,
        }
    }

    pub(crate) fn outcomes(&self) -> &Arc<execution::PipelineOutcomes> {
        &self.outcomes
    }
}

/// State an environment shares with every environment derived from it:
/// created once and never re-pointed.
pub struct Shared {
    pub reactive: reactive::Reactivity,
    pub hooks: hooks::Hooks,
    /// Count of pipeline backpressure events (channel full).
    pub backpressure_count: Arc<AtomicU64>,
    /// Gate: true while sourcing init.fsh at startup.
    /// Set builtin checks this to avoid re-persisting on boot.
    pub is_loading_init_script: Arc<AtomicBool>,
    /// Tracks whether the managed env variable has been modified from its
    /// host-initial state. When false, `run_external` can skip the env var
    /// iteration loop — the child inherits the correct environment via fork().
    pub is_env_modified: Arc<AtomicBool>,
    /// Set once when the first bare `NAME=value` auto-declares a variable, so the
    /// "prefer `let`" hint is shown at most once per session.
    pub auto_declare_warned: Arc<std::sync::atomic::AtomicBool>,
    /// PID of the most recent background job (`$!`), or 0 when there is none.
    pub last_bg_pid: Arc<std::sync::atomic::AtomicI32>,
    /// Set while the REPL is executing a command (to distinguish "command is
    /// running, no foreground job" i.e. a builtin from "REPL is idle").
    pub is_command_running: Arc<AtomicBool>,
    pub chat_mode: Arc<Mutex<Option<ChatConfig>>>,
    pub prompt_config: Arc<RwLock<PromptConfig>>,
    pub completions: Arc<RwLock<fxhash::FxHashMap<String, fshell_core::CommandCompletion>>>,
    pub ast_cache: Arc<RwLock<crate::ast_cache::AstCache>>,
    pub special_vars: Arc<special_vars::SpecialVars>,
    /// `set -u` as the POSIX engine tracks it.
    ///
    /// It is deliberately separate from [`ShellOptions::nounset`], whose
    /// default is native's: a POSIX script starts with `-u` off and turns it on
    /// with `set -u`, whatever native's configuration says.
    pub posix_nounset: Arc<AtomicBool>,
    /// Names marked `readonly` by the POSIX engine.
    pub posix_readonly: Arc<RwLock<fxhash::FxHashSet<String>>>,
    pub preview_theme: Arc<RwLock<Option<Arc<fshell_core::theme::Theme>>>>,
    pub profiler: Arc<RwLock<crate::profiler::ProfilerState>>,
    /// Best-effort per-process timing sink. Disabled unless FSH_TRACE_FILE is set.
    pub trace: Arc<crate::trace::TraceSink>,
    pub temp_files: Arc<Mutex<Vec<tempfile::TempPath>>>,
    pub keybindings: Arc<RwLock<keybindings::KeybindingRegistry>>,
    pub exe_path: Arc<PathBuf>,
    pub builtins: Arc<RwLock<FxHashMap<String, BuiltinHandler>>>,
    /// The specification of each builtin registered with one.
    pub command_specs: Arc<RwLock<FxHashMap<String, &'static crate::command::CommandSpec>>>,
    pub async_builtins: Arc<RwLock<FxHashMap<String, AsyncBuiltinHandler>>>,
    pub aliases: Arc<RwLock<indexmap::IndexMap<String, String>>>,
    pub fallback: Arc<RwLock<Option<FallbackHandler>>>,
    pub async_fallback: Arc<RwLock<Option<AsyncFallbackHandler>>>,
    /// Replaces the shell process with an external command (`exec`).
    pub exec_handler: Arc<RwLock<Option<ExecHandler>>>,
    pub config_tui_handler: Arc<RwLock<Option<ConfigTuiHandler>>>,
    /// The records' table inspector (`explore`, `@inspect`). Only a shell with
    /// the terminal frontend installs one.
    pub table_inspector: Arc<RwLock<Option<TableInspectorHandler>>>,
    pub builtins_cache: Arc<Mutex<Option<Vec<String>>>>,
    /// The results the interactive session showed. A leaf lock: nothing else
    /// is acquired while it is held.
    pub results: Arc<Mutex<results::ResultLog>>,
}

#[derive(Clone)]
pub struct Env {
    pub scope: scope::Scope,
    pub job_control: job_control::JobControl,
    pub caps: caps::Caps,
    pub prompt: prompt::Prompt,
    /// Status for the command currently being evaluated.  It is replaced at
    /// invocation boundaries and shared only by clones of that invocation
    /// (pipeline stages, scoped evaluators, and their waiters).
    pub(crate) execution: Arc<execution::ExecutionState>,
    /// Process group shared by external commands launched from one pipeline.
    pub pipeline_job: Option<Arc<job_control::PipelineJobContext>>,
    /// True for an environment created for a command invocation.  Nested
    /// invocations merge into their parent execution state instead of
    /// publishing directly to the interactive prompt.
    pub(crate) is_invocation: bool,
    pub options: Arc<RwLock<ShellOptions>>,
    /// Set by `prompt tui` for the REPL to open the prompt customizer once
    /// the command finishes; see [`Env::take_prompt_customizer_request`].
    prompt_customizer_requested: Arc<AtomicBool>,
    pub is_last_stage: bool,
    /// A later stage orders this stage's listing by a field other than
    /// `name`, so the listing is shown long whatever its records carry.
    pub presents_long: bool,
    /// Where the command this stage runs was written. A failure the stage
    /// records without a location of its own is located there.
    pub stage_span: Option<fshell_core::span::Span>,
    /// Descriptor destinations for an external command stage with output
    /// redirections. `None` means the stage has no redirections and the
    /// pipeline's route stage owns its output.
    pub stdio_plan: Option<StdioPlan>,
    /// Kernel confinement requested for the external commands this
    /// environment launches (`sandbox …`, `unsafe …`). `None` leaves the
    /// decision to the configured sandbox policy.
    pub confinement: Option<Arc<fshell_core::sandbox::SandboxProfile>>,
    /// The pipeline slot this `Env` records into, when it is a stage of a
    /// pipeline. A stage's status belongs to the stage rather than to shared
    /// state, so nothing another stage does can change it.
    stage: Option<StageSlot>,
    /// How many function calls, native or POSIX, enclose this environment.
    pub call_depth: usize,
    pub is_captured: bool,
    /// True while evaluating the body of a `try --status`: a command failure
    /// is handed to the enclosing `try` instead of being reported in place.
    pub catch_command_failures: bool,
    /// True for the environment a `sh { … }` block runs in: POSIX is the
    /// engine chosen for the block, not an outcome of routing, so builtins that
    /// describe commands report only what this frontend can run.
    pub posix_explicit: bool,
    /// True for an environment that stands in for a subshell: a pipeline
    /// stage, a `( … )` group, a capture. `exec` there must not replace the
    /// shell process, because the construct is conceptually a child of it.
    pub is_subshell: bool,
    /// When set, a statement's pipeline output is sent here instead of being
    /// written to process stdout. Used to capture the output of a
    /// `$(...)` statement list. Unbounded so a producer never blocks on a
    /// consumer that is not draining yet.
    pub output: Option<tokio::sync::mpsc::UnboundedSender<PipelinePayload>>,
    /// The traps both engines' `trap` set. A subshell gets a copy.
    pub traps: Arc<RwLock<traps::Table>>,
    pub posix_fns: Arc<RwLock<FxHashMap<String, Arc<dyn std::any::Any + Send + Sync>>>>,
    /// This shell execution environment's descriptor table. Clones of an `Env`
    /// share it; a subshell gets a copy (see [`Env::with_descriptors`]).
    pub descriptors: Arc<RwLock<descriptors::DescriptorTable>>,
    /// Set while this environment evaluates a reactive cell, to record what
    /// the evaluation reads; environments derived from it record there too.
    pub(crate) tracking: Option<Arc<reactive::Tracking>>,
    pub theme: Arc<RwLock<Arc<fshell_core::theme::Theme>>>,
    /// Explicit trace ancestry for work launched from this environment clone.
    pub trace_context: crate::trace::SpanContext,
    /// Execution mode attached to spans created through this environment.
    pub trace_mode: crate::trace::TraceMode,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum CapAction {
    ReadDir(PathBuf),
    WriteDir(PathBuf),
    ReadFile(PathBuf),
    WriteFile(PathBuf),
    Network(String),
    ReadEnv(String),
    WriteEnv(String),
    ProcessSpawn,
}

impl CapAction {
    pub fn to_resource_handle(&self) -> fshell_core::ResourceHandle {
        match self {
            CapAction::ReadDir(p) => fshell_core::ResourceHandle::ReadDir(p.clone()),
            CapAction::WriteDir(p) => fshell_core::ResourceHandle::WriteDir(p.clone()),
            CapAction::ReadFile(p) => fshell_core::ResourceHandle::ReadFile(p.clone()),
            CapAction::WriteFile(p) => fshell_core::ResourceHandle::WriteFile(p.clone()),
            CapAction::Network(host) => {
                if host == "any" {
                    fshell_core::ResourceHandle::NetworkAll
                } else {
                    fshell_core::ResourceHandle::NetworkSocket(host.clone())
                }
            }
            CapAction::ReadEnv(var) => fshell_core::ResourceHandle::ReadEnv(var.clone()),
            CapAction::WriteEnv(var) => fshell_core::ResourceHandle::WriteEnv(var.clone()),
            CapAction::ProcessSpawn => fshell_core::ResourceHandle::ProcessSpawn,
        }
    }

    pub fn format_result(&self, result: &str) -> String {
        match self {
            CapAction::ReadDir(p) => format!("ReadDir({:?}) -> {}", p, result),
            CapAction::WriteDir(p) => format!("WriteDir({:?}) -> {}", p, result),
            CapAction::ReadFile(p) => format!("ReadFile({:?}) -> {}", p, result),
            CapAction::WriteFile(p) => format!("WriteFile({:?}) -> {}", p, result),
            CapAction::Network(host) => format!("Network({}) -> {}", host, result),
            CapAction::ReadEnv(var) => format!("ReadEnv({}) -> {}", var, result),
            CapAction::WriteEnv(var) => format!("WriteEnv({}) -> {}", var, result),
            CapAction::ProcessSpawn => format!("ProcessSpawn -> {}", result),
        }
    }

    pub fn format_action(&self) -> String {
        match self {
            CapAction::ReadDir(p) => format!("ReadDir({:?})", p),
            CapAction::WriteDir(p) => format!("WriteDir({:?})", p),
            CapAction::ReadFile(p) => format!("ReadFile({:?})", p),
            CapAction::WriteFile(p) => format!("WriteFile({:?})", p),
            CapAction::Network(host) => format!("Network({})", host),
            CapAction::ReadEnv(var) => format!("ReadEnv({})", var),
            CapAction::WriteEnv(var) => format!("WriteEnv({})", var),
            CapAction::ProcessSpawn => "ProcessSpawn".to_string(),
        }
    }

    /// What a refusal states the command may not do, and the `with caps(...)`
    /// argument that would grant it.
    fn refusal(&self) -> (String, String) {
        let grant = format!("\"{}\"", self.to_resource_handle());
        let refused = match self {
            CapAction::ReadDir(p) | CapAction::ReadFile(p) => {
                format!("may not read `{}`", p.display())
            }
            CapAction::WriteDir(p) | CapAction::WriteFile(p) => {
                format!("may not write to `{}`", p.display())
            }
            CapAction::Network(host) if host == "any" => "may not use the network".to_string(),
            CapAction::Network(host) => format!("may not connect to `{host}`"),
            CapAction::ReadEnv(var) => format!("may not read the environment variable `{var}`"),
            CapAction::WriteEnv(var) => format!("may not write the environment variable `{var}`"),
            CapAction::ProcessSpawn => "may not start processes".to_string(),
        };
        (refused, grant)
    }

    /// The failure a refused action becomes. A refusal for a `reason` no
    /// grant can lift (the deny list, a sealed manifest) carries no grant.
    fn denied(&self, cmd_name: &str, reason: Option<&str>) -> EngineError {
        let (refused, grant) = self.refusal();
        let (action, grant) = match reason {
            Some(reason) => (format!("{refused}: {reason}"), None),
            None => (refused, Some(grant)),
        };
        EngineError::CapabilityDenied {
            cmd_name: cmd_name.to_string(),
            action,
            grant,
            span: None,
        }
    }
}

impl PolicyLookup for Env {
    fn level(&self, code: ErrorCode) -> Option<PolicyLevel> {
        self.options.read().error_policy.level(code)
    }
}

impl Default for Env {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Env {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Env")
            .field("scope", &self.scope)
            .field("job_control", &self.job_control)
            .field("reactive", &self.reactive)
            .field("caps", &self.caps)
            .field("hooks", &self.hooks)
            .field("prompt", &self.prompt)
            .field("options", &self.options)
            .field("backpressure_count", &self.backpressure_count)
            .field("chat_mode", &self.chat_mode)
            .field(
                "prompt_customizer_requested",
                &self.prompt_customizer_requested,
            )
            .field("completions", &self.completions)
            .finish()
    }
}

impl std::ops::Deref for Env {
    type Target = scope::Scope;
    fn deref(&self) -> &Self::Target {
        &self.scope
    }
}

fn clean_path(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut cleaned = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                cleaned.pop();
            }
            Component::CurDir => {}
            Component::Normal(c) => {
                cleaned.push(c);
            }
            Component::RootDir => {
                cleaned.push(std::path::Component::RootDir);
            }
            Component::Prefix(_p) => {
                cleaned.push(component.as_os_str());
            }
        }
    }
    cleaned
}

/// Check a capability action against a `CapsRegistry` (no lock acquisition).
fn is_action_allowed(
    action: &CapAction,
    cmd_name: &str,
    caps: &fshell_capabilities::CapsRegistry,
) -> bool {
    match action {
        CapAction::ReadDir(p) => caps.check_read_dir(p),
        CapAction::WriteDir(p) => caps.check_write_dir(p),
        CapAction::ReadFile(p) => caps.check_read_file(p),
        CapAction::WriteFile(p) => caps.check_write_file(p),
        CapAction::Network(host) => caps.check_network(host),
        CapAction::ReadEnv(var) => caps.check_env_read(var),
        CapAction::WriteEnv(var) => caps.check_env_write(var),
        CapAction::ProcessSpawn => caps.check_process_spawn(cmd_name),
    }
}

impl Env {
    /// Get the logical current working directory for this environment.
    pub fn cwd(&self) -> PathBuf {
        self.scope.cwd.read().clone()
    }

    /// Resolve a path relative to this environment's logical working directory.
    ///
    /// Shell environments are cloneable and may execute concurrently. The
    /// process-global working directory cannot represent that model safely, so
    /// shell-owned filesystem operations must resolve relative paths explicitly.
    pub fn resolve_path<P: AsRef<std::path::Path>>(&self, path: P) -> PathBuf {
        let path = path.as_ref();
        let path = match path.to_str() {
            Some("~") => self.home_dir(),
            Some(path) if path.starts_with("~/") => self.home_dir().join(&path[2..]),
            _ => path.to_path_buf(),
        };
        if path.is_absolute() {
            path
        } else {
            self.cwd().join(path)
        }
    }

    /// Set the logical current working directory for this environment,
    /// synchronizing the PWD environment variable.
    pub fn set_cwd(&self, new_cwd: PathBuf) {
        *self.scope.cwd.write() = new_cwd.clone();
        let pwd_str = new_cwd.to_string_lossy().to_string();
        {
            let mut vars = lock_vars!(self.vars.write());
            vars.insert("PWD".to_string(), Val::String(pwd_str.clone()));
            if let Some(Val::Map(env_map)) = vars.get("env") {
                let mut new_map = env_map.clone();
                new_map.insert(ustr::ustr("PWD"), Val::String(pwd_str.clone()));
                vars.insert("env".to_string(), Val::Map(new_map));
            }
        }
        self.is_env_modified.store(true, Ordering::Release);
    }

    /// Check if strict capability enforcement mode is active.
    /// Whether a traversal may enter `path` without asking. A walk skips what
    /// it may not read rather than prompting for every directory: in strict
    /// mode that is anything not held, otherwise only what is denied.
    pub fn may_read_dir(&self, path: &std::path::Path) -> bool {
        let canonical = path.canonicalize().ok();
        let strict = self.is_strict_mode();
        let caps = lock_caps!(self.caps.caps.read());
        let mut candidates = std::iter::once(path).chain(canonical.as_deref());
        if strict {
            candidates.any(|path| caps.check_read_dir(path))
        } else {
            candidates.all(|path| {
                !caps.is_denied(&fshell_core::ResourceHandle::ReadDir(path.to_path_buf()))
            })
        }
    }

    pub fn is_strict_mode(&self) -> bool {
        self.caps.caps.read().strict_mode
            || self
                .caps
                .strict_mode_temp_count
                .load(std::sync::atomic::Ordering::SeqCst)
                > 0
    }

    /// Get the current active theme (preview takes precedence over persistent).
    pub fn active_theme(&self) -> Arc<fshell_core::theme::Theme> {
        self.preview_theme
            .read()
            .clone()
            .unwrap_or_else(|| self.theme.read().clone())
    }

    /// Set the persistent theme.
    pub fn set_theme(&self, theme: Arc<fshell_core::theme::Theme>) {
        *self.theme.write() = theme;
    }

    /// Apply a temporary preview theme (reverts on next command).
    pub fn preview_theme(&self, theme: Arc<fshell_core::theme::Theme>) {
        *self.preview_theme.write() = Some(theme);
    }

    /// Clear all registered temporary files, unlinking them from disk.
    pub fn clear_temp_files(&self) {
        self.temp_files.lock().clear();
    }

    /// Seed the `env` map from the process environment the shell started in.
    /// The map is the shell's own export table from then on: it is never
    /// re-read from the process, so a name the shell unset stays unset.
    pub fn ensure_env_populated(&self) {
        let mut vars = lock_vars!(self.vars.write());
        if !matches!(vars.get("env"), Some(Val::Map(_))) {
            let mut env_map =
                fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            for (k, v) in std::env::vars() {
                env_map.insert(ustr::ustr(&k), fshell_core::Val::String(v));
            }
            vars.insert("env".to_string(), fshell_core::Val::Map(env_map));
        }
    }

    pub fn load_env_exports(&self) {
        self.ensure_env_populated();
        if let Some(cfg_dir) = resolve_config_dir() {
            let path = cfg_dir.join("env_exports.json");
            if path.exists()
                && let Ok(content) = std::fs::read_to_string(&path)
                && let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&content)
            {
                let entries: Vec<(String, fshell_core::Val)> =
                    map.into_iter().map(|(k, v)| (k, json_to_val(v))).collect();
                let mut vars = lock_vars!(self.vars.write());
                for (k, val) in &entries {
                    if let Some(Val::Map(env_map)) = vars.get_mut("env") {
                        env_map.insert(ustr::ustr(k), val.clone());
                    }
                }
                for (k, val) in entries {
                    vars.insert(k, val);
                }
            }
        }
    }

    pub fn save_exported_env_var(&self, name: &str, val: fshell_core::Val) -> Result<(), String> {
        if let Some(cfg_dir) = ensure_config_dir() {
            let path = cfg_dir.join("env_exports.json");
            let mut map = serde_json::Map::new();
            if path.exists()
                && let Ok(content) = std::fs::read_to_string(&path)
                && let Ok(serde_json::Value::Object(existing)) = serde_json::from_str(&content)
            {
                map = existing;
            }
            map.insert(name.to_string(), val_to_json(&val));
            let serialized = serde_json::to_string_pretty(&serde_json::Value::Object(map))
                .map_err(|e| e.to_string())?;
            std::fs::write(&path, serialized).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Return the status of the current logical invocation.
    pub fn exit_code(&self) -> i64 {
        self.execution.exit_code()
    }

    /// Start a new logical invocation while retaining persistent shell state.
    /// Clones made from the returned environment share this invocation's
    /// status; the parent environment does not observe it until
    /// `finish_invocation` publishes the result.
    pub fn begin_invocation(&self) -> Self {
        let mut invocation = self.clone();
        invocation.execution = Arc::new(execution::ExecutionState::new(self.exit_code()));
        invocation.is_invocation = true;
        // A `try --status` scope ends at the invocation boundary: the failure
        // of a subshell or background job is not the enclosing `try`'s to catch.
        invocation.catch_command_failures = false;
        invocation
    }

    /// A clone that shares shell state but records status in its own execution
    /// state, for work that runs concurrently with the statement that started
    /// it (a process substitution's child).
    pub fn with_isolated_execution(&self) -> Self {
        let mut clone = self.clone();
        clone.execution = Arc::new(execution::ExecutionState::new(self.exit_code()));
        clone.catch_command_failures = false;
        clone
    }

    /// Clone the environment while assigning explicit ancestry to work started
    /// from that clone. Shared shell state remains shared, but trace context is
    /// a value and is therefore safe to specialize per asynchronous task.
    pub fn with_trace_context(&self, context: crate::trace::SpanContext) -> Self {
        let mut child = self.clone();
        child.trace_context = context;
        child
    }

    /// Set trace mode on a private environment clone without changing shell state.
    pub fn with_trace_mode(&self, mode: crate::trace::TraceMode) -> Self {
        let mut child = self.clone();
        child.trace_mode = mode;
        child
    }

    /// Finish a child invocation and publish its status to the caller.
    /// Nested invocations update their parent invocation only. A top-level
    /// invocation also updates the prompt snapshot used by the REPL and
    /// handoff/session state.
    pub fn finish_invocation(&self, child: &Self) {
        self.execution.set_exit_code(child.exit_code());
        if let Some(diag) = child.get_last_error() {
            self.execution.set_last_error(diag.clone());
        }
        if !self.is_invocation {
            *self.prompt.last_exit_code.write() = child.exit_code();
            if let Some(diag) = child.get_last_error() {
                *self.prompt.last_error.write() = Some(diag);
            }
        }
    }

    /// Restore a status that is already a published shell-session value.
    pub fn set_published_exit_code(&self, code: i64) {
        self.set_exit_code(code);
        *self.prompt.last_exit_code.write() = code;
    }

    /// Commit the status of a completed statement: the value `$?` expands to.
    ///
    /// Pipeline stage routing (`is_last_stage` / `pipefail`) is handled by the
    /// caller, and stages accumulate into [`Self::stage_status`]; this is where
    /// a finalized statement publishes its result.
    pub fn set_exit_code(&self, code: i64) {
        self.execution.set_exit_code(code);
    }

    /// Give this `Env` the pipeline slot it records into.
    pub(crate) fn attach_stage(
        &mut self,
        outcomes: Arc<execution::PipelineOutcomes>,
        slot: execution::Slot,
    ) {
        self.stage = Some(StageSlot::new(outcomes, slot));
    }

    pub(crate) fn attach_pipeline_stop(&mut self, stop: tokio::sync::watch::Receiver<bool>) {
        if let Some(stage) = &mut self.stage {
            stage.stop = Some(stop);
        }
    }

    pub(crate) fn attach_downstream_input(&mut self, input: InputPreference) {
        if let Some(stage) = &mut self.stage {
            stage.downstream_input = input;
        }
    }

    pub fn downstream_input(&self) -> InputPreference {
        self.stage
            .as_ref()
            .map_or(InputPreference::Records, |s| s.downstream_input)
    }

    /// Record a status for this stage.
    ///
    /// A stage owns its own slot, so this cannot race another stage — which is
    /// what `false | true` under `pipefail` used to depend on. An `Env` that is
    /// not part of a pipeline has nowhere to record and says nothing.
    pub(crate) fn record_stage_status(&self, status: i64) {
        if let Some(stage) = &self.stage {
            stage.outcomes.record_status(stage.slot, status);
        }
    }

    pub(crate) fn complete_stage_success(&self) {
        if self.recorded_stage_status().is_none() {
            self.record_stage_status(0);
        }
    }

    /// The status this stage recorded for itself, if it recorded one.
    pub(crate) fn recorded_stage_status(&self) -> Option<i64> {
        self.stage
            .as_ref()
            .and_then(|stage| stage.outcomes.recorded_status(stage.slot))
    }

    /// Record this stage's failure.
    ///
    /// The failure travels here and not in the diagnostic's text: the text is
    /// routed, and a redirect may send it to a file or nowhere at all, while
    /// whether the command failed is a fact about the command. A warning or
    /// note records nothing: it is not a failure.
    pub fn record_stage_failure(&self, diag: fshell_core::diagnostic::Diagnostic) {
        let diag = eval::with_diagnostic_span(diag, self.stage_span.clone());
        if let Some(stage) = &self.stage
            && let Some(failure) = classify_diag(&diag, self)
        {
            stage.outcomes.record_failure(stage.slot, failure);
        }
    }

    /// How this shell writes diagnostics, before a destination resolves it.
    pub fn render_settings(&self) -> fshell_render::RenderSettings {
        let opts = self.options.read();
        fshell_render::RenderSettings {
            format: opts.error_format,
            color: opts.error_color,
            ascii: opts.ascii,
        }
    }

    /// Write `diagnostic` to the shell's own stderr in the configured format.
    ///
    /// For a failure no caller is left to propagate: the top-level drivers,
    /// hooks, startup files and cleanup that cannot replace the outcome it
    /// runs for. A pipeline stage routes through its statement's fd 2 instead.
    /// A failure the POSIX layer wrote keeps that layer's presentation, so a
    /// routed POSIX run reads the same through a driver as it does in `--posix`.
    pub fn render_diagnostic(&self, diagnostic: &Diagnostic) {
        if diagnostic.is_posix() {
            self.render_posix_diagnostic(diagnostic);
        } else {
            self.render_with(diagnostic, self.render_settings());
        }
    }

    /// Write a POSIX-frontend failure to the shell's own stderr: POSIX text,
    /// unless the user chose a format explicitly.
    pub fn render_posix_diagnostic(&self, diagnostic: &Diagnostic) {
        if let Some(rendered) =
            self.posix_diagnostic_text(diagnostic, fshell_render::Destination::Stderr)
        {
            write_stderr_stream(&rendered);
        }
    }

    /// The text a POSIX report writes through the shell's own descriptor 2,
    /// for a caller that reports to a redirection rather than the process's
    /// stderr. The destination follows where that descriptor points, so a file
    /// carries no escapes.
    pub fn posix_descriptor_text(&self, diagnostic: &Diagnostic) -> Option<String> {
        use fshell_render::Destination;
        let destination = match self.descriptor(2) {
            Some(crate::descriptors::Descriptor::Process(2)) => Destination::Stderr,
            Some(crate::descriptors::Descriptor::Process(1)) => Destination::Stdout,
            Some(_) => Destination::File,
            None => Destination::Null,
        };
        self.posix_diagnostic_text(diagnostic, destination)
    }

    fn posix_diagnostic_text(
        &self,
        diagnostic: &Diagnostic,
        destination: fshell_render::Destination,
    ) -> Option<String> {
        let configured = self.render_settings();
        let format = match configured.format {
            fshell_render::RenderFormat::Auto => fshell_render::RenderFormat::Posix,
            explicit => explicit,
        };
        fshell_render::Sink::new(
            destination,
            fshell_render::RenderSettings {
                format,
                ..configured
            },
        )
        .render(diagnostic, self)
    }

    fn render_with(&self, diagnostic: &Diagnostic, settings: fshell_render::RenderSettings) {
        let sink = fshell_render::Sink::new(fshell_render::Destination::Stderr, settings);
        if let Some(rendered) = sink.render(diagnostic, self) {
            write_stderr_stream(&rendered);
        }
    }

    /// Record a top-level failure as `$last_error` and write it to the
    /// shell's stderr.
    pub fn report_diagnostic(&self, diagnostic: &Diagnostic) {
        self.record_diagnostic(diagnostic);
        self.render_diagnostic(diagnostic);
    }

    /// Record a top-level POSIX-frontend failure and write it as POSIX text.
    pub fn report_posix_diagnostic(&self, diagnostic: &Diagnostic) {
        self.record_diagnostic(diagnostic);
        self.render_posix_diagnostic(diagnostic);
    }

    /// The effective class and severity of `diagnostic` in this shell.
    pub fn classify(
        &self,
        diagnostic: &Diagnostic,
    ) -> fshell_core::diagnostic::EffectiveDiagnostic {
        diagnostic.classify(self)
    }

    /// Record `diagnostic` as `$last_error` when it is an error a person must
    /// see: severity `Error` or higher and not allowed by policy.
    ///
    /// Warnings never replace the last error, and a suppressed diagnostic is
    /// not a failure at all.
    pub fn record_diagnostic(
        &self,
        diagnostic: &Diagnostic,
    ) -> fshell_core::diagnostic::EffectiveDiagnostic {
        let effective = self.classify(diagnostic);
        if effective.severity.is_error() && !effective.suppressed {
            self.set_last_error(diagnostic.clone());
        }
        effective
    }

    /// Record a diagnostic as the last active failure in the shell session.
    pub fn set_last_error(&self, diag: fshell_core::diagnostic::Diagnostic) {
        let val = self.diagnostic_record(&diag);
        self.execution.set_last_error(diag);
        {
            let mut vars = self.vars.write();
            vars.insert("last_error".to_string(), val.clone());
            vars.insert("err".to_string(), val);
        }
    }

    /// Retrieve the most recent diagnostic recorded in the session.
    pub fn get_last_error(&self) -> Option<fshell_core::diagnostic::Diagnostic> {
        self.execution.last_error()
    }

    /// Clear the recorded last error.
    pub fn clear_last_error(&self) {
        self.execution.clear_last_error();
    }

    /// The record a `catch` binding and `$last_error` expose.
    ///
    /// It is the JSON record plus the text of the report, so a script can show
    /// or log exactly what the shell printed.
    pub fn diagnostic_record(&self, diagnostic: &Diagnostic) -> fshell_core::Val {
        let mut record = diagnostic.record_json(self);
        let sink = fshell_render::Sink::with_context(
            fshell_render::Destination::Buffer,
            fshell_render::RenderContext::deterministic(),
        );
        if let Some(rendered) = sink.render(diagnostic, self)
            && let Some(object) = record.as_object_mut()
        {
            object.insert("rendered".into(), serde_json::Value::String(rendered));
        }
        fshell_core::Val::from(record)
    }

    /// Restore the structured last error a handoff carried.
    pub fn restore_last_error(&self, diagnostic: fshell_core::diagnostic::SerializedDiagnostic) {
        self.set_last_error(Diagnostic::from(diagnostic));
    }

    /// Record a failure a builtin discovers after its handler returned (in
    /// the task streaming its output), classified as a returned error would
    /// be. The caller sends the returned diagnostic downstream so it reaches
    /// the stage's stderr.
    pub fn record_command_failure(&self, error: Diagnostic) -> Diagnostic {
        self.record_stage_failure(error.clone());
        error
    }

    pub fn report_stage_error_code(&self, code: i64) {
        self.record_stage_status(code);
    }

    pub fn enforce_capability(&self, cmd_name: &str, action: CapAction) -> Result<(), EngineError> {
        let mut action = action;
        let (allowed, strict_mode, sealed) = {
            let caps = lock_caps!(self.caps.caps.read());

            match &mut action {
                CapAction::ReadFile(p)
                | CapAction::WriteFile(p)
                | CapAction::ReadDir(p)
                | CapAction::WriteDir(p) => {
                    if p.is_relative() {
                        *p = self.resolve_path(&*p);
                    }
                    if let Ok(canonical) = p.canonicalize() {
                        *p = canonical;
                    } else {
                        *p = clean_path(p);
                    }
                }
                _ => {}
            }

            let allowed = is_action_allowed(&action, cmd_name, &caps);
            let strict_mode = caps.strict_mode
                || self
                    .caps
                    .strict_mode_temp_count
                    .load(std::sync::atomic::Ordering::SeqCst)
                    > 0;
            (allowed, strict_mode, caps.sealed)
        };

        fshell_core::debug_log!(
            "enforce_capability: cmd_name={}, action={:?}, allowed={}",
            cmd_name,
            action,
            allowed
        );

        if allowed {
            self.log_audit(action.format_result("GRANTED"));
            return Ok(());
        }

        // Log denied attempt (before we decide what to do about it)
        self.log_audit(action.format_result("DENIED"));

        let audit_msg = action.format_action();

        // SAFETY: isatty only queries fd state, no side effects, signal-safe.
        let is_interactive = unsafe { libc::isatty(0) == 1 };

        let is_trusted = IS_TRUSTED_CONTEXT.try_with(|t| *t).unwrap_or(false);

        // A sealed registry admits only what it holds: neither trust nor an
        // answer at a prompt extends it.
        if (is_trusted && !sealed) || !strict_mode {
            // Non-strict mode or trusted context: auto-grant silently, audit trail only
            // But check deny list first — never auto-grant a denied capability
            {
                let caps = self.caps.caps.read();
                if caps.is_denied(&action.to_resource_handle()) {
                    return Err(
                        action.denied(cmd_name, Some("the session's deny list includes it"))
                    );
                }
            }
            self.log_audit(format!("{} -> AUTO_GRANTED", audit_msg));
            return Ok(());
        }

        // Strict mode: prompt interactively, otherwise deny
        if is_interactive && !sealed {
            let is_tui = std::env::var("FSH_TUI_MODE").unwrap_or_default() == "true";
            if is_tui {
                let (tx, rx) = std::sync::mpsc::channel();
                let req = CapPromptRequest {
                    cmd_name: cmd_name.to_string(),
                    action: action.clone(),
                    response_tx: tx,
                };
                let mut sent_and_recv = false;
                if self.caps.cap_prompt_tx.try_send(req).is_ok()
                    && let Ok(res) = rx.recv_timeout(std::time::Duration::from_secs(30))
                {
                    sent_and_recv = true;
                    match res {
                        CapPromptResponse::GrantOnce => {
                            {
                                let mut caps = self.caps.caps.write(); // Re-check under write lock — another thread may have already granted
                                if !is_action_allowed(&action, cmd_name, &caps) {
                                    caps.grant(action.to_resource_handle());
                                }
                                self.log_audit(format!("{} -> GRANTED_ONCE (TUI)", audit_msg));
                                return Ok(());
                            }
                        }
                        CapPromptResponse::GrantAlways => {
                            self.grant_always(&action, cmd_name);
                            self.log_audit(format!("{} -> GRANTED_ALWAYS (TUI)", audit_msg));
                            return Ok(());
                        }
                        CapPromptResponse::Deny => {
                            self.log_audit(format!("{} -> DENIED (TUI)", audit_msg));
                        }
                    }
                }
                if !sent_and_recv {
                    self.log_audit(format!("{} -> DENIED (TUI timeout/unavailable)", audit_msg));
                }
            } else {
                use std::io::Write;
                // An answer is a line, so it needs the terminal's own
                // discipline even while the session holds it raw for the line
                // editor.
                let cooked = match cook_terminal_for_reading() {
                    Ok(cooked) => cooked,
                    Err(error) => {
                        self.log_audit(format!("{} -> DENIED (terminal: {error})", audit_msg));
                        return Err(EngineError::IoError {
                            message: format!(
                                "cannot prepare the terminal for the capability prompt: {error}"
                            ),
                            span: None,
                        });
                    }
                };
                eprintln!(
                    "\x1b[1;33m[!] {} is requesting {}.\x1b[0m",
                    cmd_name, audit_msg
                );
                eprintln!("   Active PWD grants do not cover this path/resource.");
                eprintln!("   [g] Grant once  [a] Grant always  [d] Deny (Default)");
                eprint!("   > ");
                let _ = std::io::stderr().flush();
                let mut input = String::new();
                let answer = std::io::stdin().read_line(&mut input);
                drop(cooked);
                if answer.is_ok() {
                    let choice = input.trim().to_lowercase();
                    if choice == "g" {
                        let mut caps = self.caps.caps.write();
                        // Re-check under write lock — another thread may have already granted
                        if !is_action_allowed(&action, cmd_name, &caps) {
                            caps.grant(action.to_resource_handle());
                        }
                        eprintln!("\x1b[1;32mGranted once for this session.\x1b[0m");
                        return Ok(());
                    } else if choice == "a" {
                        self.grant_always(&action, cmd_name);
                        eprintln!("\x1b[1;32mGranted always and saved persistently.\x1b[0m");
                        return Ok(());
                    }
                }
            }
        }

        let reason = sealed.then_some("the script's approved manifest does not include it");
        Err(action.denied(cmd_name, reason))
    }

    /// Atomically acquire an unforgeable CapFile handle under capability validation.
    pub fn open_cap_file(
        &self,
        path: &std::path::Path,
        read: bool,
        write: bool,
        create: bool,
        append: bool,
        truncate: bool,
    ) -> Result<fshell_capabilities::CapFile, EngineError> {
        let abs_path = self.resolve_path(path);
        let clean = clean_path(&abs_path);
        if read {
            self.enforce_capability("file_read", CapAction::ReadFile(clean.clone()))?;
        }
        if write {
            self.enforce_capability("file_write", CapAction::WriteFile(clean.clone()))?;
        }
        let caps = lock_caps!(self.caps.caps.read());
        caps.open_file(&clean, read, write, create, append, truncate)
            .map_err(|e| EngineError::CapabilityDenied {
                cmd_name: "open_cap_file".to_string(),
                action: e,
                grant: None,
                span: None,
            })
    }

    /// Atomically acquire an unforgeable CapDir directory handle under capability validation.
    pub fn acquire_cap_dir(
        &self,
        path: &std::path::Path,
        read: bool,
        write: bool,
    ) -> Result<fshell_capabilities::CapDir, EngineError> {
        let abs_path = self.resolve_path(path);
        let clean = clean_path(&abs_path);
        if read {
            self.enforce_capability("dir_read", CapAction::ReadDir(clean.clone()))?;
        }
        if write {
            self.enforce_capability("dir_write", CapAction::WriteDir(clean.clone()))?;
        }
        let caps = lock_caps!(self.caps.caps.read());
        caps.acquire_dir(&clean, read, write)
            .map_err(|e| EngineError::CapabilityDenied {
                cmd_name: "acquire_cap_dir".to_string(),
                action: e,
                grant: None,
                span: None,
            })
    }

    /// Persist capabilities atomically with restricted permissions.
    /// Hold `action` for this session and persist exactly that grant. The
    /// file is written after the registry lock is released.
    fn grant_always(&self, action: &CapAction, cmd_name: &str) {
        let handle = action.to_resource_handle();
        {
            let mut caps = self.caps.caps.write();
            if !is_action_allowed(action, cmd_name, &caps) {
                caps.grant(handle.clone());
            }
        }
        if let Err(error) = fshell_capabilities::persisted::add(&handle) {
            eprintln!("fsh: could not save the grant: {error}");
        }
    }

    pub fn log_audit(&self, message: String) {
        let mut log = self.caps.audit_log.lock();
        if log.len() >= 1000 {
            log.pop_front();
        }
        log.push_back(message);
    }

    pub fn track_read(&self, path: PathBuf) {
        let Some(tracking) = &self.tracking else {
            return;
        };
        let path = self.resolve_path(path);
        let path = path.canonicalize().unwrap_or(path);
        tracking.reads.lock().insert(path);
    }

    /// Start the cell scheduler the first time a cell needs it, so a shell
    /// that never declares one never runs it.
    pub(crate) fn start_reactive_scheduler(&self) {
        let pending = self.reactive.pending_scheduler.lock().take();
        if let Some(rx) = pending {
            tokio::spawn(run_reactive_scheduler(self.clone(), rx));
        }
    }

    pub fn track_cell(&self, name: String) {
        if let Some(tracking) = &self.tracking {
            tracking.cells.lock().insert(name);
        }
    }

    pub fn new() -> Self {
        Self::new_with_trace(crate::trace::TraceSink::disabled())
    }

    /// Construct an interactive/full environment with a caller-owned trace sink.
    pub fn new_with_trace(trace: Arc<crate::trace::TraceSink>) -> Self {
        let (cap_prompt_tx, cap_prompt_rx) = tokio::sync::mpsc::channel(PIPELINE_CHANNEL_SIZE);
        let exe_path = Arc::new(crate::exe::resolve_exe());
        let initial_cwd = std::env::current_dir()
            .ok()
            .filter(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("/"));
        let trace_context = trace.root_context();
        let shared = Arc::new(Shared {
            ast_cache: Arc::new(RwLock::new(crate::ast_cache::AstCache::new(64))),
            auto_declare_warned: Arc::new(AtomicBool::new(false)),
            backpressure_count: Arc::new(AtomicU64::new(0)),
            chat_mode: Arc::new(Mutex::new(None)),
            completions: Arc::new(RwLock::new(fxhash::FxHashMap::default())),
            exe_path,
            hooks: hooks::Hooks {
                registry: Arc::new(RwLock::new(FxHashMap::default())),
            },
            is_command_running: Arc::new(AtomicBool::new(false)),
            is_env_modified: Arc::new(AtomicBool::new(false)),
            is_loading_init_script: Arc::new(AtomicBool::new(false)),
            keybindings: Arc::new(RwLock::new(keybindings::KeybindingRegistry::new())),
            last_bg_pid: Arc::new(std::sync::atomic::AtomicI32::new(0)),
            posix_nounset: Arc::new(AtomicBool::new(false)),
            posix_readonly: Arc::new(RwLock::new(Default::default())),
            preview_theme: Arc::new(RwLock::new(None)),
            profiler: Arc::new(RwLock::new(crate::profiler::ProfilerState::new(
                std::env::var("FSH_PROFILE").is_ok(),
            ))),
            prompt_config: Arc::new(RwLock::new(PromptConfig::default())),
            reactive: reactive::Reactivity::new(),
            special_vars: Arc::new(special_vars::SpecialVars::new()),
            temp_files: Arc::new(Mutex::new(Vec::new())),
            trace,
            aliases: Arc::new(RwLock::new(indexmap::IndexMap::new())),
            async_builtins: Arc::new(RwLock::new(FxHashMap::default())),
            async_fallback: Arc::new(RwLock::new(None)),
            exec_handler: Arc::new(RwLock::new(None)),
            builtins: Arc::new(RwLock::new(FxHashMap::default())),
            builtins_cache: Arc::new(Mutex::new(None)),
            results: Arc::new(Mutex::new(results::ResultLog::default())),
            command_specs: Arc::new(RwLock::new(FxHashMap::default())),
            config_tui_handler: Arc::new(RwLock::new(None)),
            table_inspector: Arc::new(RwLock::new(None)),
            fallback: Arc::new(RwLock::new(None)),
        });
        let env = Env {
            scope: scope::Scope::new(initial_cwd.clone(), Arc::clone(&shared)),
            job_control: job_control::JobControl {
                jobs: Arc::new(RwLock::new(jobs::JobTable::default())),
                job_events: Arc::new(Notify::new()),
                fg_mutex: Arc::new(Mutex::new(None)),
                fg_cvar: Arc::new(Condvar::new()),
                sigint_pending: Arc::new(AtomicBool::new(false)),
                cancellation: Arc::new(AtomicBool::new(false)),
                cancellation_notify: Arc::new(Notify::new()),
                exit_request: Arc::new(Mutex::new(None)),
            },
            caps: caps::Caps {
                caps: Arc::new(RwLock::new(CapsRegistry::new_with_defaults(
                    initial_cwd.clone(),
                ))),
                strict_mode_temp_count: Arc::new(std::sync::atomic::AtomicU32::new(0)),
                audit_log: Arc::new(Mutex::new(std::collections::VecDeque::new())),
                cap_prompt_tx: Arc::new(cap_prompt_tx),
                cap_prompt_rx: Arc::new(Mutex::new(Some(cap_prompt_rx))),
            },
            prompt: prompt::Prompt {
                git_branch_cache: Arc::new(RwLock::new(None)),
                last_exit_code: Arc::new(RwLock::new(0i64)),
                last_duration: Arc::new(RwLock::new(std::time::Duration::ZERO)),
                last_error: Arc::new(RwLock::new(None)),
                alias_suppressed: Arc::new(AtomicBool::new(false)),
                pending_suggestion: Arc::new(RwLock::new(None)),
                edit_suggestion: Arc::new(RwLock::new(None)),
                line_editor: Arc::new(AtomicBool::new(false)),
            },
            execution: Arc::new(execution::ExecutionState::new(0)),
            pipeline_job: None,
            is_invocation: false,
            options: Arc::new(RwLock::new(ShellOptions::default())),
            prompt_customizer_requested: Arc::new(AtomicBool::new(false)),
            is_last_stage: false,
            presents_long: false,
            stage_span: None,
            stdio_plan: None,
            confinement: None,
            stage: None,
            call_depth: 0,
            is_captured: false,
            catch_command_failures: false,
            posix_explicit: false,
            is_subshell: false,
            output: None,
            traps: Arc::new(RwLock::new(traps::Table::default())),
            posix_fns: Arc::new(RwLock::new(FxHashMap::default())),
            descriptors: Arc::new(RwLock::new(descriptors::DescriptorTable::inherited())),
            tracking: None,
            theme: Arc::new(RwLock::new(Arc::new(
                fshell_core::theme::Theme::default_theme(),
            ))),
            trace_context,
            trace_mode: crate::trace::TraceMode::Interactive,
        };

        // Pre-populate the shell's self-describing variables. Capability
        // modules (`net.all`, `process.spawn`) are not variables: they resolve
        // by member access in every environment, `-c` included.
        {
            let mut vars = lock_vars!(env.vars.write());
            vars.insert(
                "FSH_EXE".to_string(),
                Val::String(env.exe_path.to_string_lossy().to_string()),
            );
            vars.insert(
                "FSH_VERSION".to_string(),
                Val::String(crate::exe::version().to_string()),
            );
            vars.insert(
                "FSH_FULL_VERSION".to_string(),
                Val::String(crate::exe::full_version()),
            );
            if let Some(dt) = crate::exe::build_datetime() {
                vars.insert(
                    "FSH_BUILD_DATETIME".to_string(),
                    Val::String(dt.to_string()),
                );
            }
            if let Some(iso) = crate::exe::build_datetime_iso() {
                vars.insert(
                    "FSH_BUILD_DATETIME_ISO".to_string(),
                    Val::String(iso.to_string()),
                );
            }
            if let Some(commit) = crate::exe::git_commit() {
                vars.insert(
                    "FSH_GIT_COMMIT".to_string(),
                    Val::String(commit.to_string()),
                );
            }
        }

        // Load persisted env exports (export -U) from env_exports.json
        env.load_env_exports();

        env
    }

    /// Create a minimal environment for utility/multicall mode.
    /// Create a minimal environment for one-shot commands (`-c` mode).
    /// Skips: reactive scheduler, caps.json disk read, vars pre-population,
    /// job control, hooks, prompt state, background infrastructure.
    /// Uses an empty CapsRegistry — no disk I/O; grants come from the
    /// engine's non-strict bypass rather than held capabilities.
    pub fn for_command() -> Self {
        Self::for_command_with_trace(crate::trace::TraceSink::disabled())
    }

    /// Construct a one-shot command environment with a caller-owned trace sink.
    pub fn for_command_with_trace(trace: Arc<crate::trace::TraceSink>) -> Self {
        let initial_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let trace_context = trace.root_context();
        let shared = Arc::new(Shared {
            ast_cache: Arc::new(RwLock::new(crate::ast_cache::AstCache::new(64))),
            auto_declare_warned: Arc::new(AtomicBool::new(false)),
            backpressure_count: Arc::new(AtomicU64::new(0)),
            chat_mode: Arc::new(Mutex::new(None)),
            completions: Arc::new(RwLock::new(fxhash::FxHashMap::default())),
            exe_path: Arc::new(crate::exe::resolve_exe()),
            hooks: hooks::Hooks {
                registry: Arc::new(RwLock::new(FxHashMap::default())),
            },
            is_command_running: Arc::new(AtomicBool::new(false)),
            is_env_modified: Arc::new(AtomicBool::new(false)),
            is_loading_init_script: Arc::new(AtomicBool::new(false)),
            keybindings: Arc::new(RwLock::new(keybindings::KeybindingRegistry::new())),
            last_bg_pid: Arc::new(std::sync::atomic::AtomicI32::new(0)),
            posix_nounset: Arc::new(AtomicBool::new(false)),
            posix_readonly: Arc::new(RwLock::new(Default::default())),
            preview_theme: Arc::new(RwLock::new(None)),
            profiler: Arc::new(RwLock::new(crate::profiler::ProfilerState::new(true))),
            prompt_config: Arc::new(RwLock::new(PromptConfig::default())),
            reactive: reactive::Reactivity::new(),
            special_vars: Arc::new(special_vars::SpecialVars::new()),
            temp_files: Arc::new(Mutex::new(Vec::new())),
            trace,
            aliases: Arc::new(RwLock::new(indexmap::IndexMap::new())),
            async_builtins: Arc::new(RwLock::new(FxHashMap::default())),
            async_fallback: Arc::new(RwLock::new(None)),
            exec_handler: Arc::new(RwLock::new(None)),
            builtins: Arc::new(RwLock::new(FxHashMap::default())),
            builtins_cache: Arc::new(Mutex::new(None)),
            results: Arc::new(Mutex::new(results::ResultLog::default())),
            command_specs: Arc::new(RwLock::new(FxHashMap::default())),
            config_tui_handler: Arc::new(RwLock::new(None)),
            table_inspector: Arc::new(RwLock::new(None)),
            fallback: Arc::new(RwLock::new(None)),
        });
        let env = Env {
            scope: scope::Scope::new(initial_cwd.clone(), Arc::clone(&shared)),
            job_control: job_control::JobControl {
                jobs: Arc::new(RwLock::new(jobs::JobTable::default())),
                job_events: Arc::new(Notify::new()),
                fg_mutex: Arc::new(Mutex::new(None)),
                fg_cvar: Arc::new(Condvar::new()),
                sigint_pending: Arc::new(AtomicBool::new(false)),
                cancellation: Arc::new(AtomicBool::new(false)),
                cancellation_notify: Arc::new(Notify::new()),
                exit_request: Arc::new(Mutex::new(None)),
            },
            caps: {
                let mut caps = fshell_capabilities::CapsRegistry::new_permissive();
                caps.grant(fshell_core::ResourceHandle::ReadDir(initial_cwd.clone()));
                caps::Caps {
                    caps: Arc::new(RwLock::new(caps)),
                    strict_mode_temp_count: Arc::new(std::sync::atomic::AtomicU32::new(0)),
                    audit_log: Arc::new(Mutex::new(std::collections::VecDeque::new())),
                    cap_prompt_tx: Arc::new(tokio::sync::mpsc::channel(1).0),
                    cap_prompt_rx: Arc::new(Mutex::new(None)),
                }
            },
            prompt: prompt::Prompt {
                git_branch_cache: Arc::new(RwLock::new(None)),
                last_exit_code: Arc::new(RwLock::new(0i64)),
                last_duration: Arc::new(RwLock::new(std::time::Duration::ZERO)),
                last_error: Arc::new(RwLock::new(None)),
                alias_suppressed: Arc::new(AtomicBool::new(false)),
                pending_suggestion: Arc::new(RwLock::new(None)),
                edit_suggestion: Arc::new(RwLock::new(None)),
                line_editor: Arc::new(AtomicBool::new(false)),
            },
            execution: Arc::new(execution::ExecutionState::new(0)),
            pipeline_job: None,
            is_invocation: false,
            options: Arc::new(RwLock::new(ShellOptions::default())),
            prompt_customizer_requested: Arc::new(AtomicBool::new(false)),
            is_last_stage: false,
            presents_long: false,
            stage_span: None,
            stdio_plan: None,
            confinement: None,
            stage: None,
            call_depth: 0,
            is_captured: false,
            catch_command_failures: false,
            posix_explicit: false,
            is_subshell: false,
            output: None,
            traps: Arc::new(RwLock::new(traps::Table::default())),
            posix_fns: Arc::new(RwLock::new(FxHashMap::default())),
            descriptors: Arc::new(RwLock::new(descriptors::DescriptorTable::inherited())),
            tracking: None,
            theme: Arc::new(RwLock::new(Arc::new(
                fshell_core::theme::Theme::default_theme(),
            ))),
            trace_context,
            trace_mode: crate::trace::TraceMode::Command,
        };

        {
            let mut vars = env.vars.write();
            vars.insert(
                "PWD".to_string(),
                Val::String(initial_cwd.to_string_lossy().to_string()),
            );
            vars.insert(
                "FSH_EXE".to_string(),
                Val::String(env.exe_path.to_string_lossy().to_string()),
            );
            vars.insert(
                "FSH_VERSION".to_string(),
                Val::String(crate::exe::version().to_string()),
            );
            vars.insert(
                "FSH_FULL_VERSION".to_string(),
                Val::String(crate::exe::full_version()),
            );
            if let Some(dt) = crate::exe::build_datetime() {
                vars.insert(
                    "FSH_BUILD_DATETIME".to_string(),
                    Val::String(dt.to_string()),
                );
            }
            if let Some(iso) = crate::exe::build_datetime_iso() {
                vars.insert(
                    "FSH_BUILD_DATETIME_ISO".to_string(),
                    Val::String(iso.to_string()),
                );
            }
            if let Some(commit) = crate::exe::git_commit() {
                vars.insert(
                    "FSH_GIT_COMMIT".to_string(),
                    Val::String(commit.to_string()),
                );
            }
        }

        env
    }

    /// This environment with its own descriptor table, for a subshell or any
    /// evaluation whose redirections must not reach the caller's table.
    pub fn with_descriptors(&self, table: descriptors::DescriptorTable) -> Self {
        let mut env = self.clone();
        env.descriptors = Arc::new(RwLock::new(table));
        env
    }

    /// A copy of one descriptor binding; never hold the table across `.await`.
    pub fn descriptor(&self, fd: i32) -> Option<descriptors::Descriptor> {
        self.descriptors.read().get(fd).cloned()
    }

    /// Create a lightweight child scope without cloning the full `Env`.
    ///
    /// `local_vars` becomes the innermost frame, linked to this environment's
    /// existing local scope (if any), so lookups still see enclosing bindings
    /// (function parameters, outer loop variables) instead of losing them.
    pub fn push_scope(&self, local_vars: scope::Frame) -> Self {
        let local_vars = match &self.local_vars {
            Some(parent) => Arc::new(scope::LocalScope::child(local_vars, parent.clone())),
            None => Arc::new(scope::LocalScope::new(local_vars)),
        };
        Env {
            scope: scope::Scope {
                local_vars: Some(local_vars),
                vars: self.scope.vars.clone(),
                fns: self.scope.fns.clone(),
                cwd: self.scope.cwd.clone(),
                shared: Arc::clone(&self.scope.shared),
            },
            job_control: self.job_control.clone(),
            caps: self.caps.clone(),
            prompt: self.prompt.clone(),
            execution: self.execution.clone(),
            pipeline_job: self.pipeline_job.clone(),
            is_invocation: self.is_invocation,
            options: self.options.clone(),
            prompt_customizer_requested: self.prompt_customizer_requested.clone(),
            is_last_stage: self.is_last_stage,
            presents_long: self.presents_long,
            stage_span: self.stage_span.clone(),
            stdio_plan: self.stdio_plan.clone(),
            confinement: self.confinement.clone(),
            stage: self.stage.clone(),
            call_depth: self.call_depth,
            is_captured: self.is_captured,
            catch_command_failures: self.catch_command_failures,
            posix_explicit: self.posix_explicit,
            is_subshell: self.is_subshell,
            output: self.output.clone(),
            traps: self.traps.clone(),
            posix_fns: self.posix_fns.clone(),
            descriptors: self.descriptors.clone(),
            tracking: self.tracking.clone(),
            theme: self.theme.clone(),
            trace_context: self.trace_context,
            trace_mode: self.trace_mode,
        }
    }

    /// Block until the given job_id is no longer the foreground job.
    /// Uses a Condvar so the thread is parked by the OS (no CPU waste).
    pub fn wait_foreground(&self, job_id: usize) -> Result<(), String> {
        let mut guard = self.job_control.fg_mutex.lock();
        while *guard == Some(job_id) {
            let result = self
                .job_control
                .fg_cvar
                .wait_for(&mut guard, std::time::Duration::from_secs(86400));
            if result.timed_out() {
                return Err("Foreground job timed out after 24 hours".to_string());
            }
        }
        Ok(())
    }

    /// Clear the foreground job and wake any thread waiting on it.
    pub fn clear_foreground(&self, job_id: usize) -> Result<(), String> {
        let mut guard = self.job_control.fg_mutex.lock();
        if *guard == Some(job_id) {
            *guard = None;
        }
        self.job_control.fg_cvar.notify_all();
        Ok(())
    }

    /// Read the current foreground job ID (if any).
    pub fn foreground_job(&self) -> Option<usize> {
        *self.job_control.fg_mutex.lock()
    }

    /// Set the foreground job ID (used during job setup).
    pub fn set_foreground_job(&self, job_id: Option<usize>) -> Result<(), String> {
        let mut guard = self.job_control.fg_mutex.lock();
        *guard = job_id;
        Ok(())
    }
    // Registry methods — per-instance builtins, aliases, and fallback handler.
    /// Register a builtin handler for the given name.
    pub fn register_builtin(&self, name: &str, handler: BuiltinHandler) {
        let mut reg = self.builtins.write();
        reg.insert(name.to_string(), handler);
        self.command_specs.write().remove(name);
        // Invalidate the builtins cache
        let mut cache = self.builtins_cache.lock();
        *cache = None;
    }

    /// Register an asynchronous builtin handler.
    ///
    /// Async handlers run on the engine runtime and may safely await other
    /// engine operations. They are intended for builtins whose behavior is
    /// inherently asynchronous, such as interactive interfaces that launch a
    /// nested command or perform async I/O. Synchronous handlers remain the
    /// right choice for ordinary blocking builtins and continue to run on the
    /// blocking pool.
    pub fn register_async_builtin<F, Fut>(&self, name: &str, handler: F)
    where
        F: Fn(
                Option<PipeStream>,
                Vec<Val>,
                Env,
                PipeSender,
                Option<fshell_core::span::Span>,
            ) -> Fut
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), Diagnostic>> + Send + 'static,
    {
        let handler: AsyncBuiltinHandler = Arc::new(move |input, args, env, output, span| {
            Box::pin(handler(input, args, env, output, span))
        });
        self.async_builtins
            .write()
            .insert(name.to_string(), handler);
        self.command_specs.write().remove(name);
        let mut cache = self.builtins_cache.lock();
        *cache = None;
    }

    /// Register a builtin by its specification. The handler receives the
    /// arguments as the signature parsed them; `--help` prints the
    /// specification's help, and arguments it does not admit fail with its
    /// usage before the handler runs.
    pub fn register_command<F>(&self, spec: &'static crate::command::CommandSpec, handler: F)
    where
        F: Fn(
                Option<PipeStream>,
                crate::command::Arguments,
                &Env,
                PipeSender,
                Option<fshell_core::span::Span>,
            ) -> Result<(), Diagnostic>
            + Send
            + Sync
            + 'static,
    {
        use crate::command::Invocation;
        let parsed: BuiltinHandler =
            Arc::new(
                move |input, args, env, output, span| match spec.parse(&args) {
                    Ok(Invocation::Run(arguments)) => handler(input, arguments, env, output, span),
                    Ok(Invocation::Help(spec)) => env.emit_help(spec, output),
                    Err(error) => Err(Diagnostic::from(error).maybe_with_span(span)),
                },
            );
        for name in spec.names() {
            self.register_builtin(name, parsed.clone());
        }
        self.record_spec(spec);
    }

    /// [`Env::register_command`] for a handler that runs as a future.
    pub fn register_async_command<F, Fut>(
        &self,
        spec: &'static crate::command::CommandSpec,
        handler: F,
    ) where
        F: Fn(
                Option<PipeStream>,
                crate::command::Arguments,
                Env,
                PipeSender,
                Option<fshell_core::span::Span>,
            ) -> Fut
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), Diagnostic>> + Send + 'static,
    {
        use crate::command::Invocation;
        let handler = Arc::new(handler);
        for name in spec.names() {
            let handler = handler.clone();
            self.register_async_builtin(name, move |input, args, env, output, span| {
                let ready =
                    |result| -> Pin<Box<dyn Future<Output = Result<(), Diagnostic>> + Send>> {
                        Box::pin(std::future::ready(result))
                    };
                match spec.parse(&args) {
                    Ok(Invocation::Run(arguments)) => {
                        Box::pin(handler(input, arguments, env, output, span))
                    }
                    Ok(Invocation::Help(spec)) => ready(env.emit_help(spec, output)),
                    Err(error) => ready(Err(Diagnostic::from(error).maybe_with_span(span))),
                }
            });
        }
        self.record_spec(spec);
    }

    /// Make `spec` the registered command's specification, and so its
    /// contract.
    fn record_spec(&self, spec: &'static crate::command::CommandSpec) {
        for name in spec.names() {
            self.command_specs.write().insert(name.to_string(), spec);
        }
    }

    /// Print a command's help, or pass it downstream as one text record.
    fn emit_help(
        &self,
        spec: &crate::command::CommandSpec,
        output: PipeSender,
    ) -> Result<(), Diagnostic> {
        let text = spec.help_text_for_stdout();
        if self.writes_directly() {
            use std::io::Write;
            return match std::io::stdout().lock().write_all(text.as_bytes()) {
                Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
                    Err(Diagnostic::for_code(
                        ErrorCode::IoError,
                        format!("cannot write to stdout: {error}"),
                    ))
                }
                _ => Ok(()),
            };
        }
        tokio::spawn(async move {
            // A closed downstream stage has nothing left to read.
            let _ = output
                .send(PipelinePayload::Data(Arc::new(Val::String(text))))
                .await;
        });
        Ok(())
    }

    /// The specification of the builtin `name` would run, when it has one.
    /// An alias, a function or a disabled builtin shadowing it has none.
    pub fn command_spec(&self, name: &str) -> Option<&'static crate::command::CommandSpec> {
        if self.fns.read().contains_key(name)
            || self.posix_fns.read().contains_key(name)
            || self.get_alias(name).is_some()
            || (self.get_builtin(name).is_none() && self.get_async_builtin(name).is_none())
        {
            return None;
        }
        self.command_specs.read().get(name).copied()
    }

    /// Every registered specification, in no particular order.
    pub fn command_specs(&self) -> Vec<&'static crate::command::CommandSpec> {
        self.command_specs.read().values().copied().collect()
    }

    /// `args` as the builtin `name` takes them: as text, when it takes words.
    pub fn builtin_arguments(&self, name: &str, args: Vec<Val>) -> Vec<Val> {
        if !self
            .builtin_contract(name)
            .is_some_and(|contract| contract.word_arguments)
        {
            return args;
        }
        args.into_iter()
            .map(|arg| match arg {
                Val::Int(_) | Val::Float(_) | Val::Bool(_) => Val::String(arg.to_text()),
                other => other,
            })
            .collect()
    }

    /// Whether this environment's output reaches no consumer in the shell: it
    /// runs the last stage and is not captured, so what it writes goes to the
    /// shell's standard output as it is.
    pub fn writes_directly(&self) -> bool {
        !self.is_captured && self.is_last_stage
    }

    /// Whether records written directly at the shell's standard output are
    /// rendered for the person reading them, rather than written as the bytes
    /// the command produced ([`crate::presentation::to_person`]).
    pub fn presents_records(&self) -> bool {
        self.writes_directly() && crate::presentation::to_person(self)
    }

    /// Whether the builtin `name` declines this invocation in favour of the
    /// standard utility it shadows, which must exist on the shell's PATH: the
    /// builtin does not implement the arguments, they read standard input and
    /// no pipeline (`piped`) feeds the command, or the output is direct and
    /// the utility presents it. See [`crate::command::Shadowing`].
    pub fn builtin_declines(&self, name: &str, args: &[Val], piped: bool) -> bool {
        let Some(spec) = self.command_spec(name) else {
            return false;
        };
        if !self.spec_declines(spec, args, piped, self.writes_directly()) {
            return false;
        }
        let path = self.vars.read().get("PATH").map(Val::to_text);
        crate::eval::is_external_command_at(name, path.as_deref(), &self.cwd())
    }

    /// The fields of the records the builtin `name` sends a downstream stage
    /// when it starts a pipeline with `args`: `None` when no builtin with a
    /// schema runs (an alias, a function or the shadowed utility takes the
    /// call) or its schema leaves the shape open.
    pub fn emitted_fields(
        &self,
        name: &str,
        args: &[Val],
    ) -> Option<&'static [crate::contracts::Field]> {
        let schema = self.builtin_contract(name)?.schema?;
        let args = self.builtin_arguments(name, args.to_vec());
        if let Some(spec) = self.command_spec(name)
            && self.spec_declines(spec, &args, false, false)
        {
            return None;
        }
        schema(&args)
    }

    /// Whether a specified command leaves these arguments to its utility:
    /// its signature does not admit them, or admits them only for the utility
    /// to act on. `--help` describes the utility. `direct` says the output
    /// reaches no consumer in the shell.
    pub fn spec_declines(
        &self,
        spec: &'static crate::command::CommandSpec,
        args: &[Val],
        piped: bool,
        direct: bool,
    ) -> bool {
        use crate::command::Invocation;
        let Some(shadowing) = &spec.contract.shadows else {
            return false;
        };
        let Ok(Invocation::Run(arguments)) = spec.parse(args) else {
            return true;
        };
        let holds = |predicate: Option<fn(&crate::command::Arguments) -> bool>| {
            predicate.is_some_and(|predicate| predicate(&arguments))
        };
        holds(shadowing.defers)
            || (!piped && holds(shadowing.reads_stdin))
            || (direct && holds(shadowing.utility_presents))
    }

    /// The representation the command `name` reads, in dispatch order.
    ///
    /// An alias that does not shadow a command expands into stages of its own,
    /// and a function produces its body's output: their edges convert nothing,
    /// and the stages they expand into declare what they read. A builtin
    /// declares it in its contract; anything else is an external utility, which
    /// reads bytes exactly as written.
    pub fn command_input_preference(&self, name: &str) -> InputPreference {
        let is_function =
            self.fns.read().contains_key(name) || self.posix_fns.read().contains_key(name);
        let is_builtin = self.get_builtin(name).is_some() || self.get_async_builtin(name).is_some();
        if self.get_alias(name).is_some() && !is_builtin && !is_function {
            return InputPreference::Either;
        }
        if is_function {
            return InputPreference::Either;
        }
        if let Some(contract) = self.builtin_contract(name) {
            return contract.input;
        }
        if is_builtin {
            return InputPreference::Records;
        }
        InputPreference::Bytes
    }

    /// The contract of the builtin `name` would run: its specification's.
    /// A command registered without one, and an alias, a function or a
    /// disabled builtin shadowing it, has none.
    pub fn builtin_contract(&self, name: &str) -> Option<&'static crate::command::Contract> {
        self.command_spec(name).map(|spec| &spec.contract)
    }

    pub fn invalidate_builtins_cache(&self) {
        let mut cache = self.builtins_cache.lock();
        *cache = None;
    }

    /// Look up a builtin handler by name.
    pub fn get_builtin(&self, name: &str) -> Option<BuiltinHandler> {
        {
            let opts = self.options.read();
            if opts.disabled_builtins.iter().any(|d| d == name) {
                return None;
            }
        }
        let reg = self.builtins.read();
        reg.get(name).cloned()
    }

    /// Look up an asynchronous builtin handler by name.
    pub fn get_async_builtin(&self, name: &str) -> Option<AsyncBuiltinHandler> {
        {
            let opts = self.options.read();
            if opts.disabled_builtins.iter().any(|d| d == name) {
                return None;
            }
        }
        let reg = self.async_builtins.read();
        reg.get(name).cloned()
    }

    /// Return all builtin names (sorted, cached).
    pub fn get_all_builtins(&self) -> Vec<String> {
        let mut cache = self.builtins_cache.lock();
        if let Some(ref names) = *cache {
            let opts = self.options.read();
            return names
                .iter()
                .filter(|n| !opts.disabled_builtins.contains(n))
                .cloned()
                .collect();
        }
        let reg = self.builtins.read();
        let mut names: Vec<String> = reg.keys().cloned().collect();
        let async_reg = self.async_builtins.read();
        names.extend(
            async_reg
                .keys()
                .filter(|name| !reg.contains_key(*name))
                .cloned(),
        );
        names.sort();
        *cache = Some(names.clone());

        let opts = self.options.read();
        names
            .into_iter()
            .filter(|n| !opts.disabled_builtins.contains(n))
            .collect()
    }

    /// Insert or replace an alias. Returns the previous expansion if one existed.
    pub fn register_alias(&self, name: &str, expansion: &str) -> Option<String> {
        let mut reg = self.aliases.write();
        reg.insert(name.to_string(), expansion.to_string())
    }

    /// Retrieve the expansion for an alias name, or None if not defined.
    pub fn get_alias(&self, name: &str) -> Option<String> {
        let reg = self.aliases.read();
        reg.get(name).cloned()
    }

    /// Remove an alias. Returns the expansion that was removed, or None.
    pub fn remove_alias(&self, name: &str) -> Option<String> {
        let mut reg = self.aliases.write();
        reg.shift_remove(name)
    }

    /// Return a snapshot of all current (name, expansion) pairs.
    pub fn get_all_aliases(&self) -> Vec<(String, String)> {
        let reg = self.aliases.read();
        reg.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Set the fallback handler for commands not found as builtins or user functions.
    pub fn set_fallback_handler(&self, handler: FallbackHandler) {
        let mut reg = self.fallback.write();
        *reg = Some(handler);
    }

    /// Get the fallback handler, if set.
    pub fn get_fallback_handler(&self) -> Option<FallbackHandler> {
        let reg = self.fallback.read();
        reg.clone()
    }

    /// Set the asynchronous fallback used for external commands.
    ///
    /// Async fallbacks own the complete lifetime of a command stage: the
    /// returned future must not resolve until process exit and all output
    /// forwarding are complete. The synchronous fallback remains available
    /// for compatibility with extensions that cannot be migrated yet.
    pub fn set_async_fallback_handler(&self, handler: AsyncFallbackHandler) {
        let mut reg = self.scope.async_fallback.write();
        *reg = Some(handler);
    }

    /// Get the asynchronous external-command fallback, if registered.
    pub fn get_async_fallback_handler(&self) -> Option<AsyncFallbackHandler> {
        let reg = self.scope.async_fallback.read();
        reg.clone()
    }

    /// Install the handler `exec` uses to replace the process.
    pub fn set_exec_handler(&self, handler: ExecHandler) {
        let mut reg = self.scope.exec_handler.write();
        *reg = Some(handler);
    }

    /// Get the process-replacing handler, if registered.
    pub fn get_exec_handler(&self) -> Option<ExecHandler> {
        let reg = self.scope.exec_handler.read();
        reg.clone()
    }

    /// Register the interactive configuration TUI handler.
    pub fn set_config_tui_handler(&self, handler: ConfigTuiHandler) {
        let mut reg = self.scope.config_tui_handler.write();
        *reg = Some(handler);
    }

    /// Get the registered configuration TUI handler, if any.
    pub fn get_config_tui_handler(&self) -> Option<ConfigTuiHandler> {
        let reg = self.scope.config_tui_handler.read();
        reg.clone()
    }

    /// Register the table inspector that `explore` and `@inspect` open.
    pub fn set_table_inspector(&self, handler: TableInspectorHandler) {
        *self.scope.table_inspector.write() = Some(handler);
    }

    /// The table inspector, when one is installed and this stage's output
    /// reaches a person at the terminal. A caller that gets `None` renders
    /// the records itself.
    pub fn table_inspector(&self) -> Option<TableInspectorHandler> {
        if !self.presents_records() {
            return None;
        }
        self.scope.table_inspector.read().clone()
    }

    /// Launch the interactive configuration TUI.
    ///
    /// Suspends session logging so the real terminal TTY is available, executes the handler,
    /// and restores the terminal context on exit.
    pub fn run_config_tui(&self) -> Result<(), Diagnostic> {
        let handler = self.get_config_tui_handler();
        if let Some(h) = handler {
            crate::suspend_session_logging();
            h(self).map_err(|e| Diagnostic::engine(ErrorCode::General, format!("config tui: {e}")))
        } else {
            Err(Diagnostic::engine(
                ErrorCode::General,
                "config tui: interactive configuration is only available in an interactive REPL session",
            ))
        }
    }
}

pub use fshell_core::env_utils::resolve_config_dir;

pub fn ensure_config_dir() -> Option<PathBuf> {
    let dir = resolve_config_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

pub fn config_dir() -> Option<PathBuf> {
    ensure_config_dir()
}

pub fn cache_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("FSH_CACHE_DIR") {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var("FSH_HOME")
        .ok()
        .or_else(|| std::env::var("HOME").ok())?;
    let dir = PathBuf::from(home).join(".cache").join("fsh");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// Wait for a foreground external command until it stops or exits; see
/// [`jobs::wait_foreground_process`]. Called from a blocking context.
pub fn wait_for_job_sync(env: &Env, pid: i32, job_id: usize, restore_terminal: bool) -> i32 {
    jobs::wait_foreground_process(env, pid, job_id, restore_terminal, true, jobs::Retain::No)
}

/// Wait for one stage of a foreground pipeline, leaving the shared foreground
/// marker to the executor, which clears it once every stage has joined. The
/// group's leader is left unreaped; see [`job_control::PipelineJobContext`].
pub fn wait_for_pipeline_stage_sync(env: &Env, pid: i32, job_id: usize, leads_group: bool) -> i32 {
    let retain = if leads_group {
        jobs::Retain::GroupLeader
    } else {
        jobs::Retain::No
    };
    jobs::wait_foreground_process(env, pid, job_id, false, false, retain)
}

fn forward_signal(env: &Env, signal: libc::c_int) {
    let fg_job = { env.foreground_job() };
    if let Some(job_id) = fg_job {
        let pgid = lock_jobs!(env.job_control.jobs.read())
            .get(job_id)
            .map(|job| job.pgid);
        if let Some(pgid) = pgid {
            unsafe {
                libc::kill(-pgid, signal);
            }
        }
    }
}

/// Listen for the signals the shell handles itself. The streams exist before
/// this returns, so a signal sent right after start-up, as `kill -USR1 $$` is,
/// is never lost to its default action.
///
/// Each signal goes to its trap first: a trapped one waits for its action at
/// the next command boundary, an ignored one does nothing, and only an
/// untrapped one gets the shell's own handling.
pub fn setup_signal_handlers(env: Env) {
    use tokio::signal::unix::{Signal as Stream, SignalKind, signal};
    let listen = |number: libc::c_int| -> Option<Stream> {
        match signal(SignalKind::from_raw(number)) {
            Ok(stream) => {
                traps::note_listening(number);
                Some(stream)
            }
            Err(error) => {
                eprintln!(
                    "fsh: cannot handle SIG{}: {error}",
                    signals::name(number).unwrap_or("?")
                );
                None
            }
        }
    };
    let streams = (
        listen(libc::SIGINT),
        listen(libc::SIGTSTP),
        listen(libc::SIGTERM),
        listen(libc::SIGQUIT),
        listen(libc::SIGHUP),
        listen(libc::SIGCHLD),
        listen(libc::SIGWINCH),
        listen(libc::SIGUSR1),
        listen(libc::SIGUSR2),
    );
    let (
        Some(mut sigint),
        Some(mut sigtstp),
        Some(mut sigterm),
        Some(mut sigquit),
        Some(mut sighup),
        Some(mut sigchld),
        Some(mut sigwinch),
        Some(mut sigusr1),
        Some(mut sigusr2),
    ) = streams
    else {
        return;
    };
    tokio::spawn(async move {
        let trapped = |number| traps::deliver(&env, number) != traps::Delivery::Default;
        'signal_loop: loop {
            if env.job_control.cancellation.load(Ordering::Acquire) {
                break;
            }
            // NOTE: tokio::select! polls branches in order of declaration.
            // This priority ordering is intentional: SIGINT is prioritized
            // over other signals like SIGTSTP or SIGTERM to ensure quick interactive responsiveness.
            tokio::select! {
                _ = sigint.recv() => {
                    spawn_signal_hooks("sigint", &env);
                    if trapped(libc::SIGINT) {
                        continue;
                    }
                    let fg_job = { env.foreground_job() };
                    if fg_job.is_some() {
                        forward_signal(&env, libc::SIGINT);
                    } else {
                        println!();
                        let _ = std::io::Write::flush(&mut std::io::stdout());
                    }
                    // Set unconditionally: in-process stages poll `sigint_pending`
                    // (see `Env::pipeline_cancelled`), so a mixed pipeline such as
                    // `ls --tree | wc -l` stops instead of running to completion.
                    env.request_pipeline_interrupt();
                }
                _ = sigwinch.recv() => {
                    forward_signal(&env, libc::SIGWINCH);
                    spawn_signal_hooks("sigwinch", &env);
                    traps::deliver(&env, libc::SIGWINCH);
                }
                _ = sigtstp.recv() => {
                    spawn_signal_hooks("sigtstp", &env);
                    if trapped(libc::SIGTSTP) {
                        continue;
                    }
                    let fg_job = { env.foreground_job() };
                    if fg_job.is_some() {
                        forward_signal(&env, libc::SIGTSTP);
                    } else if !env.is_command_running.load(Ordering::Relaxed)
                        && !env.job_control.jobs.read().has_background()
                    {
                        unsafe { libc::raise(libc::SIGSTOP); }
                    } else if env.is_command_running.load(Ordering::Relaxed) {
                        // Builtin running in-process: abort it (can't suspend+resume)
                        env.request_pipeline_interrupt();
                    }
                }
                _ = sigterm.recv() => {
                    spawn_signal_hooks("sigterm", &env);
                    if trapped(libc::SIGTERM) {
                        continue;
                    }
                    forward_signal(&env, libc::SIGTERM);
                    env.request_shell_cancellation();
                    break 'signal_loop;
                }
                _ = sigquit.recv() => {
                    spawn_signal_hooks("sigquit", &env);
                    if trapped(libc::SIGQUIT) {
                        continue;
                    }
                    forward_signal(&env, libc::SIGQUIT);
                    env.request_shell_cancellation();
                    break 'signal_loop;
                }
                _ = sighup.recv() => {
                    spawn_signal_hooks("sighup", &env);
                    if trapped(libc::SIGHUP) {
                        continue;
                    }
                    forward_signal(&env, libc::SIGHUP);
                    env.request_shell_cancellation();
                    break 'signal_loop;
                }
                _ = sigchld.recv() => {
                    spawn_signal_hooks("sigchld", &env);
                    traps::deliver(&env, libc::SIGCHLD);
                }
                _ = sigusr1.recv() => {
                    user_signal(&env, libc::SIGUSR1, "sigusr1");
                }
                _ = sigusr2.recv() => {
                    user_signal(&env, libc::SIGUSR2, "sigusr2");
                }
            }
        }
    });
}

/// The shell sends itself signal `number`, as `kill $$` does. A trapped or
/// ignored signal is taken at once, so its action runs before the next command
/// as surely as when it comes from outside, and a user signal with neither a
/// trap nor a hook ends the shell before `kill` returns. Returns whether the
/// signal was taken; otherwise it still has to be sent.
pub fn signal_self(env: &Env, number: libc::c_int) -> bool {
    if number == 0 {
        return false;
    }
    if traps::deliver(env, number) != traps::Delivery::Default {
        return true;
    }
    let event = match number {
        libc::SIGUSR1 => "sigusr1",
        libc::SIGUSR2 => "sigusr2",
        _ => return false,
    };
    if get_hooks(event, env).is_empty() {
        traps::die_by(number);
    }
    false
}

/// A user signal runs its `on` hooks or its trap; with neither it ends the
/// shell, as it would any process.
fn user_signal(env: &Env, number: libc::c_int, event: &'static str) {
    let hooked = !get_hooks(event, env).is_empty();
    if hooked {
        spawn_signal_hooks(event, env);
    }
    if traps::deliver(env, number) == traps::Delivery::Default && !hooked {
        traps::die_by(number);
    }
}

#[allow(clippy::result_large_err)]
pub type BuiltinHandler = Arc<
    dyn Fn(
            Option<PipeStream>,
            Vec<Val>,
            &Env,
            PipeSender,
            Option<fshell_core::span::Span>,
        ) -> Result<(), Diagnostic>
        + Send
        + Sync,
>;

#[allow(clippy::type_complexity)]
pub type AsyncBuiltinHandler = Arc<
    dyn Fn(
            Option<PipeStream>,
            Vec<Val>,
            Env,
            PipeSender,
            Option<fshell_core::span::Span>,
        ) -> Pin<Box<dyn Future<Output = Result<(), Diagnostic>> + Send>>
        + Send
        + Sync,
>;

// Pipeline channel defaults

/// Default buffer size for inter-stage pipeline channels.
pub(crate) const PIPELINE_CHANNEL_SIZE: usize = 1024;

/// Read the configured pipeline channel size from env options, falling back to the constant.
pub fn pipeline_channel_size(env: &Env) -> usize {
    env.options.read().pipeline_channel_size
}

/// A failure collected from a pipeline stage while it runs.
///
/// Distinguishes a logical `false` (a `filter` that dropped everything, a
/// failed `test`: exit code 1, no user-visible error) and a *reported* failure
/// (a command that could not be found, say: the shell has already told the user
/// and continues with the command's status) from a hard error carrying its full
/// diagnostic, so control-flow decisions never rely on string matching against
/// error text.
#[derive(Clone, Debug)]
pub(crate) enum PipelineFailure {
    ConditionFalse,
    /// The command failed as a command. It is not an engine failure, so the
    /// statement continues with `status` instead of unwinding. The diagnostic
    /// travels with it so a `try --status` can hand it to its catch.
    Reported {
        status: i64,
        diagnostic: fshell_core::diagnostic::Diagnostic,
    },
    /// The engine failed. The diagnostic travels with the failure.
    ///
    /// A stage records the class whether or not its diagnostic text ever reached
    /// the collector: routing and consumption move diagnostics around without
    /// changing what happened, so classification must not depend on arrival.
    Hard(fshell_core::diagnostic::Diagnostic),
}

impl PipelineFailure {
    /// The status this failure leaves behind.
    ///
    /// A reported failure carries the command's own status. An engine failure
    /// aborts, so it leaves a plain failure behind whatever its code's default
    /// status says.
    pub(crate) fn status(&self) -> i64 {
        match self {
            PipelineFailure::ConditionFalse => 1,
            PipelineFailure::Reported { status, .. } => *status,
            PipelineFailure::Hard(_) => 1,
        }
    }
}

/// The single finalized outcome of a pipeline.
///
/// Pipeline stages may run concurrently and therefore cannot decide shell
/// control flow or render diagnostics themselves. They report payloads and
/// typed failures; the pipeline owner reduces those observations to this
/// value exactly once.
#[derive(Clone, Debug)]
pub(crate) struct PipelineOutcome {
    pub exit_code: i64,
    pub failure: Option<PipelineFailure>,
    /// Every failing diagnostic the pipeline emitted, in ledger order.
    ///
    /// The ledger selects one failure for the status and `$last_error`; the
    /// engine failures among the others are attached to it as related reports,
    /// so no stage's report is suppressed by another stage's failure.
    pub reports: Vec<fshell_core::diagnostic::Diagnostic>,
}

fn note_hard(last_hard: &mut Option<PipelineFailure>, failure: &PipelineFailure) {
    if matches!(failure, PipelineFailure::Hard(_)) {
        *last_hard = Some(failure.clone());
    }
}

/// Reduce a pipeline's per-stage outcomes to the statement's outcome.
///
/// POSIX defines a pipeline's status as its last command's, and `pipefail` as
/// the last command that failed. The per-stage ledger answers both for every
/// stage instead of for whichever one happened to write last, which is what the
/// single status slot could not do.
///
/// A failure's class outranks its status: an engine-level error aborts, then a
/// reported failure carries the command's status and the statement carries on.
pub(crate) fn pipeline_finalize(
    outcomes: &crate::execution::PipelineOutcomes,
    failures: Vec<PipelineFailure>,
    pipefail: bool,
) -> PipelineOutcome {
    let stages = outcomes.command_stages();
    let last_recorded = stages.last().and_then(|stage| stage.status());
    let mut exit_code = if pipefail {
        stages
            .iter()
            .rev()
            .find_map(|stage| stage.status().filter(|status| *status != 0))
            .unwrap_or(0)
    } else {
        // A stage that recorded nothing exited cleanly.
        last_recorded.unwrap_or(0)
    };

    let mut last_hard: Option<PipelineFailure> = None;
    let mut last_reported: Option<i64> = None;
    let mut saw_condition_false = false;
    let mut reports: Vec<fshell_core::diagnostic::Diagnostic> = Vec::new();
    for failure in &failures {
        match failure {
            PipelineFailure::ConditionFalse => saw_condition_false = true,
            PipelineFailure::Reported { status, diagnostic } => {
                last_reported = Some(*status);
                if !reports.contains(diagnostic) {
                    reports.push(diagnostic.clone());
                }
            }
            PipelineFailure::Hard(diag) => {
                note_hard(&mut last_hard, failure);
                if !reports.contains(diag) {
                    reports.push(diag.clone());
                }
            }
        }
    }
    // A failure recorded by a stage keeps its class even when the diagnostic's
    // text never reached the collector.
    for stage in &stages {
        match stage.failure() {
            Some(PipelineFailure::ConditionFalse) => saw_condition_false = true,
            Some(PipelineFailure::Reported { status, diagnostic }) => {
                last_reported = Some(*status);
                if !reports.contains(diagnostic) {
                    reports.push(diagnostic.clone());
                }
            }
            Some(failure @ PipelineFailure::Hard(diag)) => {
                note_hard(&mut last_hard, failure);
                if !reports.contains(diag) {
                    reports.push(diag.clone());
                }
            }
            None => {}
        }
    }
    // A hard failure is never status 0: it aborts the statement, so whatever the
    // other stages recorded must not read as success.
    if last_hard.is_some() {
        exit_code = exit_code.max(1);
    } else {
        // A diagnostic that no stage recorded is a fallback, not an override:
        // when the ledger already accounts for the failure, POSIX still takes the
        // last command's status, so `nosuchcmd | count` is the count's success.
        let reported = last_reported.or(saw_condition_false.then_some(1));
        let unspecified = if pipefail {
            exit_code == 0
        } else {
            !stages.iter().any(|stage| stage.status().is_some())
        };
        if unspecified && let Some(status) = reported {
            exit_code = status;
        }
    }

    // The pipeline's own output boundary finishes last, so a failure there is the
    // last word on the pipeline's success — and a redirection that failed leaves
    // the pipeline failing, whatever the stages exited with.
    if let Some(failure) = outcomes.boundary_outcome().failure() {
        match failure {
            PipelineFailure::ConditionFalse => saw_condition_false = true,
            PipelineFailure::Reported { status, diagnostic } => {
                last_reported = Some(*status);
                if !reports.contains(diagnostic) {
                    reports.push(diagnostic.clone());
                }
            }
            failure @ PipelineFailure::Hard(diag) => {
                note_hard(&mut last_hard, failure);
                if !reports.contains(diag) {
                    reports.push(diag.clone());
                }
            }
        }
        exit_code = exit_code.max(1);
    }

    let failure = if last_hard.is_some() {
        last_hard
    } else if let Some(reported) = reports.iter().rev().find(|diagnostic| {
        matches!(
            diagnostic.class(),
            fshell_core::diagnostic::FailureClass::Command { .. }
        )
    }) {
        Some(PipelineFailure::Reported {
            status: last_reported.unwrap_or(i64::from(
                reported
                    .class()
                    .status()
                    .map_or(1, fshell_core::diagnostic::ExitStatus::get),
            )),
            diagnostic: reported.clone(),
        })
    } else if saw_condition_false {
        Some(PipelineFailure::ConditionFalse)
    } else {
        None
    };
    PipelineOutcome {
        exit_code,
        failure,
        reports,
    }
}

/// Apply a finalized pipeline outcome to shell control flow.
///
/// A hard failure returns the diagnostic itself, so the caller's control-flow
/// path never converts it back into a typed error and never loses its code,
/// labels or class. Every other hard report is attached as a related
/// diagnostic, because the ledger selects one failure for the status and
/// `$last_error` but does not suppress the others.
pub(crate) fn apply_pipeline_outcome(
    env: &Env,
    outcome: PipelineOutcome,
) -> Result<Flow, fshell_core::diagnostic::Diagnostic> {
    env.set_exit_code(outcome.exit_code);
    // Ctrl+C is flow, not a failure: it passes through `catch` untouched and
    // leaves 130 behind for `$?`.
    if env.take_pending_sigint() {
        env.set_exit_code(130);
        return Ok(Flow::Interrupted);
    }
    // `$last_error` is the last error a foreground statement classified. A
    // warning never replaces it, and neither does a diagnostic policy allowed.
    for report in &outcome.reports {
        env.record_diagnostic(report);
    }
    // An engine failure is an error whether or not `errexit` is on: a `try`
    // around it must see the error, and a caller that does not catch it exits.
    if let Some(PipelineFailure::Hard(diag)) = &outcome.failure {
        let mut diag = diag.clone();
        for report in outcome.reports {
            if report == diag {
                continue;
            }
            if matches!(
                env.classify(&report).class,
                fshell_core::diagnostic::FailureClass::Engine
            ) {
                diag = diag.with_related(report);
            }
        }
        return Err(diag);
    }
    // A `try --status` hands the command failure to its catch before `errexit`
    // can end the shell.
    if env.catch_command_failures
        && let Some(PipelineFailure::Reported { diagnostic, .. }) = &outcome.failure
    {
        return Err(diagnostic.clone());
    }
    if env.options.read().errexit && outcome.exit_code != 0 {
        return Ok(Flow::Exit(outcome.exit_code as i32));
    }

    match outcome.failure {
        // Logical false in an earlier stage must not make a successful
        // finalized pipeline skip a following `&&` branch.
        Some(PipelineFailure::ConditionFalse) if outcome.exit_code != 0 => Ok(Flow::ConditionFalse),
        Some(PipelineFailure::ConditionFalse) => Ok(Flow::Normal),
        // A reported failure has already reached the user and its status is
        // committed above: a command's failure is not a reason to unwind.
        Some(PipelineFailure::Reported { .. }) => Ok(Flow::Normal),
        Some(PipelineFailure::Hard(_)) | None => Ok(Flow::Normal),
    }
}

/// Send a pipeline payload with try_send first for backpressure visibility.
/// Logs a warning (rate-limited) and bumps the backpressure counter when the channel is full.
#[allow(clippy::result_unit_err)]
pub async fn send_with_backpressure(
    env: &Env,
    tx: &PipeSender,
    payload: PipelinePayload,
) -> Result<(), ()> {
    if env.pipeline_cancelled() {
        return Err(());
    }
    match tx.try_send(payload) {
        Ok(()) => Ok(()),
        Err(tokio::sync::mpsc::error::TrySendError::Full(returned)) => {
            let _ = env.backpressure_count.fetch_add(1, Ordering::Relaxed);
            // Only warn on the first backpressure event — this is normal flow
            // control when the consumer is slower than the producer.
            // Subsequent events are silently handled by the blocking send().
            // Use FSH_DEBUG=1 for detailed backpressure tracking.
            if std::env::var("FSH_DEBUG").as_deref() == Ok("1") {
                let count = env.backpressure_count.load(Ordering::Relaxed);
                eprintln!("[fshell] pipeline backpressure ({} events)", count);
            }
            tokio::select! {
                result = tx.send(returned) => result.map_err(|_| ()),
                _ = env.wait_pipeline_cancelled() => Err(()),
            }
        }
        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => Err(()),
    }
}

// Git completion cache

pub const GIT_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// Invalidate the git branch completion cache (called on chpwd).
pub fn invalidate_git_cache(env: &Env) {
    let mut cache = env.prompt.git_branch_cache.write();
    *cache = None;
}

// Hook system

/// Canonical hook event names. Dispatched events must all appear here so they
/// can be registered.
pub const HOOK_EVENTS: [&str; 13] = [
    "precmd", "preexec", "chpwd", "exit", "sigint", "sigterm", "sigusr1", "sigusr2", "sighup",
    "sigquit", "sigchld", "sigwinch", "sigtstp",
];

/// Map a user-written event name to its canonical form: case-insensitive, and
/// `INT`/`SIGINT` both accepted.
pub fn normalize_hook_event(event: &str) -> Option<String> {
    let lower = event.to_ascii_lowercase();
    if HOOK_EVENTS.contains(&lower.as_str()) {
        return Some(lower);
    }
    let with_prefix = format!("sig{lower}");
    if HOOK_EVENTS.contains(&with_prefix.as_str()) {
        return Some(with_prefix);
    }
    None
}

/// Register a function name as a hook for the given event.
pub fn register_hook(event: &str, fn_name: &str, env: &Env) -> Result<(), String> {
    let normalized = normalize_hook_event(event).ok_or_else(|| {
        format!(
            "Unknown hook '{}'. Valid: {:?}",
            event,
            HOOK_EVENTS.as_slice()
        )
    })?;
    let mut hooks = env.hooks.registry.write();
    let entry = hooks.entry(normalized).or_default();
    if !entry.contains(&fn_name.to_string()) {
        entry.push(fn_name.to_string());
    }
    Ok(())
}

/// Remove a function from a hook event.
pub fn remove_hook(event: &str, fn_name: &str, env: &Env) -> Result<(), String> {
    let normalized = normalize_hook_event(event).unwrap_or_else(|| event.to_ascii_lowercase());
    let mut hooks = env.hooks.registry.write();
    if let Some(list) = hooks.get_mut(&normalized) {
        list.retain(|n| n != fn_name);
    }
    Ok(())
}

/// Get all hooks for an event.
pub fn get_hooks(event: &str, env: &Env) -> Vec<String> {
    let hooks = env.hooks.registry.read();
    hooks.get(event).cloned().unwrap_or_default()
}

/// True iff the diagnostic is a logical `false` condition: status 1, no
/// report. Centralizes the false-versus-failure distinction so collectors and
/// `&&`/`||` never inspect diagnostic text.
pub fn is_condition_false_diag(diag: &fshell_core::diagnostic::Diagnostic) -> bool {
    diag.is_condition_false()
}

/// Classify a stage diagnostic into the failure it represents.
///
/// This is the one place that decides what a stage's failure means:
///
/// * logical `false` is silent and yields status 1;
/// * a *reported* failure (a command that could not be found) is an observation
///   about the command, which the shell prints and carries on from;
/// * anything else is an engine-level error, which aborts the statement.
///
/// The class and severity come from [`Env::classify`], so a policy that denies
/// an advisory produces a reported failure here and nowhere else.
pub(crate) fn classify_diag(
    diag: &fshell_core::diagnostic::Diagnostic,
    env: &Env,
) -> Option<PipelineFailure> {
    use fshell_core::diagnostic::FailureClass;
    if diag.is_condition_false() {
        return Some(PipelineFailure::ConditionFalse);
    }
    let effective = env.classify(diag);
    if effective.suppressed {
        return None;
    }
    match effective.class {
        FailureClass::Engine => Some(PipelineFailure::Hard(diag.clone())),
        FailureClass::Command { status } => Some(PipelineFailure::Reported {
            status: i64::from(status.get()),
            diagnostic: diag.clone(),
        }),
        FailureClass::Advisory => None,
    }
}

/// Print a stage diagnostic where routing sent it.
///
/// Only *reported* failures print here. A command that could not be found says
/// so on the shell's stderr — and suppressing that is exactly what `2>/dev/null`
/// is for — while an engine-level error is the shell's own report, rendered by
/// whoever handles the abort. Either way the failure is already recorded in the
/// pipeline's ledger, so the text can go anywhere, including nowhere.
pub(crate) fn render_stage_diag(env: &Env, diag: &fshell_core::diagnostic::Diagnostic) {
    use fshell_core::diagnostic::FailureClass;
    let effective = env.classify(diag);
    if diag.is_condition_false()
        || matches!(effective.class, FailureClass::Engine)
        || (matches!(effective.class, FailureClass::Command { .. }) && env.catch_command_failures)
    {
        return;
    }
    env.render_diagnostic(diag);
}

/// Write command stderr stream content to the shell's stderr.
///
/// Unredirected fd-2 bytes reaching a statement boundary are output, not a
/// failure: the command already recorded its own status, and stderr text
/// carries none. Newline handling mirrors `write_val_stdout` so `1>&2`
/// reroutes stay byte-identical with the terminal writer.
pub(crate) fn write_stderr_stream(text: &str) {
    use std::io::Write;
    let err = std::io::stderr();
    let mut handle = err.lock();
    if text.ends_with('\n') {
        let _ = handle.write_all(text.as_bytes());
    } else {
        let _ = writeln!(handle, "{text}");
    }
    let _ = handle.flush();
}

/// Write subprocess stderr without text-record newline or sentinel conversion.
pub(crate) fn write_stderr_bytes(bytes: &[u8]) {
    use std::io::Write;
    fshell_tty::mark_cursor_state_unknown_for_stderr_output(bytes);
    let mut error = std::io::stderr().lock();
    let _ = error.write_all(bytes);
    let _ = error.flush();
}

thread_local! {
    static IS_RUNNING_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Execute all registered hooks for an event. AWAITS inline — not spawned.
/// Skips if already inside a hook (prevents infinite recursion).
/// Run the hooks registered for `event`. Each runs as a call of its
/// function: `return` ends that hook and an error is reported without
/// stopping the others. A hook that runs `exit` stops the rest and its
/// status is returned: the shell is to leave with it.
pub async fn run_hooks(event: &str, env: &Env) -> Option<i32> {
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            IS_RUNNING_HOOK.with(|running| running.set(false));
        }
    }
    if IS_RUNNING_HOOK.with(|running| running.replace(true)) {
        return None;
    }
    let _running = Running;

    for fn_name in get_hooks(event, env) {
        let def = lock_fns!(env.fns.read()).get(&fn_name).cloned();
        if let Some(def) = def {
            if !def.params.is_empty() {
                env.render_diagnostic(&Diagnostic::warning(
                    ErrorCode::TypeErrorArgCount,
                    format!(
                        "`{event}` hook `{fn_name}` ignored: a hook function takes no parameters"
                    ),
                ));
                continue;
            }
            match crate::function::call(&fn_name, &def, Vec::new(), env).await {
                Ok(crate::function::Call {
                    end: crate::function::CallEnd::Exit(code),
                    ..
                }) => return Some(code),
                Ok(_) => {}
                Err(diag) => env.report_diagnostic(
                    &diag.with_note(format!("in the `{event}` hook `{fn_name}`")),
                ),
            }
        } else if let Some(builtin) = env.get_builtin(&fn_name) {
            let (tx, _rx) = crate::pipe_channel(100);
            if let Err(diag) = builtin(None, vec![], env, tx, None) {
                env.report_diagnostic(
                    &diag.with_note(format!("in the `{event}` hook `{fn_name}`")),
                );
            }
        } else {
            env.render_diagnostic(&Diagnostic::warning(
                ErrorCode::FunctionNotFound,
                format!("`{event}` hook `{fn_name}` ignored: no such function"),
            ));
        }
    }
    None
}

/// Run the `on exit` hooks as the shell leaves with `code`, and return the
/// status it leaves with: an `exit` in a hook replaces it.
pub async fn run_exit_hooks(env: &Env, code: i32) -> i32 {
    let code = traps::run_exit(env, code).await;
    env.set_exit_code(code as i64);
    run_hooks("exit", env).await.unwrap_or(code)
}

/// Run a signal's hooks in a task of their own. A hook that runs `exit`
/// ends the shell, after its `on exit` hooks.
fn spawn_signal_hooks(event: &'static str, env: &Env) {
    let env = env.clone();
    tokio::spawn(async move {
        if let Some(code) = run_hooks(event, &env).await {
            let code = run_exit_hooks(&env, code).await;
            let _ = fshell_tty::raw::disable_raw_mode();
            crate::trace::TraceSink::exit_process(
                &env.trace,
                env.trace_context,
                env.trace_mode,
                code,
                crate::trace::SpanOutcome::Exit,
            );
        }
    });
}

/// Evaluate an `on <signal> { <handler> }` statement.
/// Registers a hook for the given signal event.
pub async fn dispatch_on_signal(
    signal: &str,
    handler: &fshell_core::OnHandler,
    env: &Env,
) -> Result<(), EngineError> {
    match handler {
        fshell_core::OnHandler::FunctionName(fn_name) => {
            register_hook(signal, fn_name, env).map_err(|e| EngineError::Generic {
                message: e,
                span: None,
            })?;
        }
        fshell_core::OnHandler::Block(body) => {
            let fn_name = format!("_on_{signal}");
            // Register the inline block as a synthetic function
            {
                let mut fns = env.fns.write();
                fns.insert(
                    fn_name.clone(),
                    Arc::new(FnDef {
                        params: Vec::new(),
                        ret_type: None,
                        body: body.clone(),
                    }),
                );
            }
            register_hook(signal, &fn_name, env).map_err(|e| EngineError::Generic {
                message: e,
                span: None,
            })?;
        }
    }
    Ok(())
}

pub type FallbackHandler = Arc<
    dyn Fn(
            &str,
            Vec<Val>,
            Option<PipeStream>,
            &Env,
            PipeSender,
            bool,
            Option<fshell_core::span::Span>,
        ) -> Result<(), Diagnostic>
        + Send
        + Sync,
>;

/// The diagnostic for a name the shell reserves for itself, if `name` is one.
///
/// A reserved name is never a user variable: a value bound to it would either
/// be ignored or hide what the shell reports.
pub fn reserved_variable(name: &str) -> Option<Diagnostic> {
    match name {
        "env" => Some(
            Diagnostic::engine(
                ErrorCode::ImmutableVariable,
                "`env` is the shell's environment and cannot be assigned",
            )
            .with_help("Use `export NAME=value` to change one of its variables."),
        ),
        "options" => Some(
            Diagnostic::engine(
                ErrorCode::ImmutableVariable,
                "`options` is the shell's options and cannot be assigned",
            )
            .with_help("Use `setopt`, `unsetopt` or `config set` to change one."),
        ),
        "last_error" | "err" => Some(
            Diagnostic::engine(
                ErrorCode::ImmutableVariable,
                format!("`{name}` records the last diagnostic and is set only by the shell"),
            )
            .with_help("Read it; the shell sets it when a foreground error is classified."),
        ),
        _ => None,
    }
}

/// The status a shell leaves with when `exec` cannot run its command, as POSIX
/// assigns it: 127 when the command was not found, 126 when it was found but
/// could not be executed.
pub fn exec_failure_status(error: &Diagnostic) -> i32 {
    match error.code() {
        fshell_core::diagnostic::ErrorCode::CommandNotFound => 127,
        _ => 126,
    }
}

/// Replace the shell process with `name`, or say why the command cannot run.
///
/// A handler returns only on failure: on success the process image is gone.
pub type ExecHandler = Arc<
    dyn Fn(&str, Vec<Val>, &Env, Option<fshell_core::span::Span>) -> Result<(), Diagnostic>
        + Send
        + Sync,
>;

#[allow(clippy::type_complexity)]
pub type AsyncFallbackHandler = Arc<
    dyn Fn(
            &str,
            Vec<Val>,
            Option<PipeStream>,
            Env,
            PipeSender,
            bool,
            Option<fshell_core::span::Span>,
        ) -> Pin<Box<dyn Future<Output = Result<(), Diagnostic>> + Send>>
        + Send
        + Sync,
>;

// Extracted modules
pub mod command;
pub mod compat;
pub mod contracts;
pub mod csv;
pub use contracts::{Field, InputPreference, Kind};
pub mod eval;
pub mod glob;
pub mod handoff;
pub mod jobs;
pub mod ordering;
pub mod pipeline;
pub mod presentation;
pub mod shape;
pub mod suggestions;
pub mod table;
#[cfg(test)]
pub mod tests;
pub mod undo;
pub mod word;

pub use eval::{
    ExprOutcome, eval_expr, eval_expr_flow, eval_stmt, get_path_executables,
    get_path_executables_at, invalidate_path_cache, is_external_command, is_external_command_at,
    normalize_path_for_cwd, pattern_matches, prefetch_path_cache, refresh_path_cache_blocking,
    resolve_cached_command_path, resolve_cached_command_path_at, values_equal, warmup_path_cache,
};
pub use ordering::{cmp_vals, missing_field_diagnostic};
pub use pipeline::{
    collect_pipeline, execute_pipeline, populate_env_from_host, run_script, run_script_named,
    run_statements, spawn_pipeline_stream,
};
pub use suggestions::{
    command_not_found, get_suggested_command, is_script_trusted, parse_json_value,
};

pub(crate) use eval::{
    PATH_CACHE, expand_alias_with_args, render_bar_chart, render_table, run_boundary_operator,
    table_width_bound,
};

impl Env {
    /// Return the shell's HOME value, falling back to the host environment
    /// only before the shell has initialized its environment map.
    pub fn home_dir(&self) -> PathBuf {
        if let Some(Val::String(home)) = self.vars.read().get("HOME") {
            return PathBuf::from(home);
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    /// True when a running pipeline should stop: the shell is being cancelled
    /// (SIGTERM/SIGQUIT/SIGHUP) or the user pressed Ctrl+C and no foreground
    /// child process consumed it. Stage loops poll this so an in-process
    /// pipeline is interruptible.
    pub fn pipeline_cancelled(&self) -> bool {
        self.job_control.cancellation.load(Ordering::Acquire)
            || self.job_control.sigint_pending.load(Ordering::Acquire)
            || self
                .stage
                .as_ref()
                .and_then(|s| s.stop.as_ref())
                .is_some_and(|rx| *rx.borrow())
    }

    pub fn request_pipeline_interrupt(&self) {
        self.job_control
            .sigint_pending
            .store(true, Ordering::Release);
        self.job_control.cancellation_notify.notify_waiters();
    }

    /// Consume a pending Ctrl+C: true once per signal.
    pub fn take_pending_sigint(&self) -> bool {
        self.job_control
            .sigint_pending
            .swap(false, Ordering::AcqRel)
    }

    pub fn request_prompt_customizer(&self) {
        self.prompt_customizer_requested
            .store(true, Ordering::Release);
    }

    /// Take a pending customizer request, so each request opens it once.
    pub fn take_prompt_customizer_request(&self) -> bool {
        self.prompt_customizer_requested
            .swap(false, Ordering::AcqRel)
    }

    pub fn request_shell_cancellation(&self) {
        self.job_control.cancellation.store(true, Ordering::Release);
        self.job_control.cancellation_notify.notify_waiters();
    }

    /// Notification-driven cancellation for receivers and backpressured sends.
    pub async fn wait_pipeline_cancelled(&self) {
        let mut stop = self.stage.as_ref().and_then(|s| s.stop.clone());
        loop {
            let notified = self.job_control.cancellation_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.pipeline_cancelled() {
                return;
            }
            if let Some(rx) = &mut stop {
                tokio::select! {
                    _ = &mut notified => {},
                    result = rx.changed() => { if result.is_err() { stop = None; } }
                }
            } else {
                notified.await;
            }
        }
    }

    /// Bind `$0` and the positional parameters a shell is invoked with: a
    /// script's path and its operands, or for `-c` the operands after the
    /// command.
    pub fn set_invocation_arguments(&self, arg0: &str, arguments: &[String]) {
        let mut vars = self.vars.write();
        vars.insert("0".to_string(), Val::String(arg0.to_string()));
        for (index, argument) in arguments.iter().enumerate() {
            vars.insert((index + 1).to_string(), Val::String(argument.clone()));
        }
        let list = Val::List(arguments.iter().cloned().map(Val::String).collect());
        vars.insert("@".to_string(), list.clone());
        vars.insert("*".to_string(), list);
        vars.insert("#".to_string(), Val::Int(arguments.len() as i64));
    }

    /// Set a shell variable without exporting to the environment.
    pub fn set_shell_var(&self, key: &str, val: Val) {
        if self.options.read().allexport {
            return self.set_exported_var(key, val);
        }
        if let Some(ref locals) = self.local_vars {
            locals.declare(key, val.clone());
        }
        self.vars.write().insert(key.to_string(), val);
    }

    /// Set a variable and export it to this shell's child environment.
    pub fn set_exported_var(&self, key: &str, val: Val) {
        if let Some(ref locals) = self.local_vars {
            locals.declare(key, val.clone());
        }
        {
            let mut vars = self.vars.write();
            vars.insert(key.to_string(), val.clone());
            self.ensure_env_map_insert(&mut vars, key, val);
        }
        self.is_env_modified.store(true, Ordering::Release);
        if key == "PATH" {
            crate::eval::invalidate_path_cache();
        }
    }

    /// Promote a variable to the environment (export without value).
    ///
    /// Membership of the `env` map is the export attribute, so a name that has
    /// no value yet is recorded with `Val::Null`: `export FOO` does not put FOO
    /// in a child's environment, but a later `FOO=bar` does. Returns whether the
    /// variable already had a value.
    pub fn export_existing_var(&self, key: &str) -> bool {
        let value;
        {
            let mut vars = self.vars.write();
            value = vars.get(key).cloned();
            self.ensure_env_map_insert(&mut vars, key, value.clone().unwrap_or(Val::Null));
        }
        self.is_env_modified.store(true, Ordering::Release);
        if key == "PATH" {
            crate::eval::invalidate_path_cache();
        }
        value.is_some()
    }

    /// The value a child process would see for `key`: `None` when it is not
    /// exported or has no value.
    pub fn exported_value(&self, key: &str) -> Option<Val> {
        self.ensure_env_populated();
        let vars = self.vars.read();
        let Some(Val::Map(map)) = vars.get("env") else {
            return None;
        };
        let inherited = map.get(&ustr::ustr(key))?;
        let value = vars.get(key).unwrap_or(inherited);
        (!matches!(value, Val::Null)).then(|| value.clone())
    }

    /// Remove a variable from shell vars and environment.
    pub fn unset_var(&self, key: &str) {
        if let Some(ref locals) = self.local_vars {
            locals.remove(key);
        }
        {
            let mut vars = self.vars.write();
            vars.remove(key);
            if let Some(Val::Map(map)) = vars.get_mut("env") {
                map.swap_remove(&ustr::ustr(key));
            }
        }
        self.is_env_modified.store(true, Ordering::Release);
        if key == "PATH" {
            crate::eval::invalidate_path_cache();
        }
    }

    fn ensure_env_map_insert(&self, vars: &mut FxHashMap<String, Val>, key: &str, val: Val) {
        match vars.get_mut("env") {
            Some(Val::Map(map)) => {
                map.insert(ustr::ustr(key), val);
            }
            _ => {
                let mut env_map =
                    fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                for (k, v) in std::env::vars() {
                    env_map.insert(ustr::ustr(&k), Val::String(v));
                }
                env_map.insert(ustr::ustr(key), val);
                vars.insert("env".to_string(), Val::Map(env_map));
            }
        }
    }
}
pub(crate) use pipeline::val_type_precedence;
fn topological_sort(
    nodes: &std::collections::HashSet<String>,
    deps: &FxHashMap<String, std::collections::HashSet<String>>,
) -> Result<Vec<String>, EngineError> {
    let mut visited = std::collections::HashSet::new();
    let mut temp = std::collections::HashSet::new();
    let mut order = Vec::new();

    fn visit(
        node: &str,
        deps: &FxHashMap<String, std::collections::HashSet<String>>,
        visited: &mut std::collections::HashSet<String>,
        temp: &mut std::collections::HashSet<String>,
        order: &mut Vec<String>,
    ) -> Result<(), EngineError> {
        if temp.contains(node) {
            return Err(EngineError::CycleDetected { span: None });
        }
        if !visited.contains(node) {
            temp.insert(node.to_string());
            if let Some(node_deps) = deps.get(node) {
                for dep in node_deps {
                    visit(dep, deps, visited, temp, order)?;
                }
            }
            temp.remove(node);
            visited.insert(node.to_string());
            order.push(node.to_string());
        }
        Ok(())
    }

    for node in nodes {
        visit(node, deps, &mut visited, &mut temp, &mut order)?;
    }

    Ok(order)
}

#[allow(clippy::type_complexity)]
/// Evaluate one cell, publish its value and record what it read, so a change
/// to one of those cells or files re-evaluates it.
async fn trigger_eval(
    name: &str,
    cells: &FxHashMap<String, (fshell_core::Pipeline, watch::Sender<Arc<Vec<Val>>>)>,
    deps: &mut FxHashMap<String, std::collections::HashSet<String>>,
    file_watcher: &std::sync::mpsc::Sender<reactive::WatchRequest>,
    env: &Env,
) -> Result<(), Diagnostic> {
    let Some((pipeline, tx)) = cells.get(name) else {
        return Ok(());
    };

    let tracking = Arc::new(reactive::Tracking::default());
    let mut evaluating = env.clone();
    evaluating.tracking = Some(Arc::clone(&tracking));

    let result = collect_pipeline(pipeline, &evaluating).await.map(|vals| {
        let _ = tx.send(Arc::new(vals));
    });

    let tracked_paths = std::mem::take(&mut *tracking.reads.lock());
    let tracked_cells = std::mem::take(&mut *tracking.cells.lock());

    deps.insert(name.to_string(), tracked_cells);
    let _ = file_watcher.send((name.to_string(), tracked_paths));
    result
}

pub async fn run_reactive_scheduler(env: Env, mut rx: tokio::sync::mpsc::Receiver<ReactiveEvent>) {
    #[allow(clippy::type_complexity)]
    let mut cells: FxHashMap<String, (fshell_core::Pipeline, watch::Sender<Arc<Vec<Val>>>)> =
        FxHashMap::default();
    let mut deps: FxHashMap<String, std::collections::HashSet<String>> = FxHashMap::default();
    let mut declarations: FxHashMap<String, CellReady> = FxHashMap::default();
    let file_watcher = reactive::spawn_file_watcher(env.reactive.tx.clone());

    while let Some(event) = rx.recv().await {
        if env.job_control.cancellation.load(Ordering::Acquire) {
            break;
        }
        let mut dirty = std::collections::HashSet::new();
        let mut accept = |event| match event {
            ReactiveEvent::RegisterCell {
                name,
                pipeline,
                tx,
                ready,
            } => {
                cells.insert(name.clone(), (pipeline, tx));
                declarations.insert(name.clone(), ready);
                dirty.insert(name);
            }
            ReactiveEvent::TriggerCell(name) => {
                dirty.insert(name);
            }
        };
        accept(event);
        // Drain all pending events to avoid losing events under load
        while let Ok(next_event) = rx.try_recv() {
            accept(next_event);
        }

        let all_names: std::collections::HashSet<String> = cells.keys().cloned().collect();
        let order = match topological_sort(&all_names, &deps) {
            Ok(o) => o,
            Err(error) => {
                env.render_diagnostic(&error.diagnostic());
                continue;
            }
        };

        let mut affected = dirty;

        // Trace downstream dependencies
        for node in &order {
            if let Some(node_deps) = deps.get(node)
                && node_deps.iter().any(|d| affected.contains(d))
            {
                affected.insert(node.clone());
            }
        }

        // Re-evaluate affected cells in exact topological order
        for node in &order {
            if affected.contains(node) {
                let result = trigger_eval(node, &cells, &mut deps, &file_watcher, &env).await;
                match (declarations.remove(node), result) {
                    // The declaration reports its own first evaluation.
                    (Some(ready), result) => {
                        let _ = ready.send(result);
                    }
                    // Keep the last successful snapshot visible. A transient
                    // failure must be observable as a structured diagnostic,
                    // not as an empty value that looks like a query result.
                    (None, Err(error)) => {
                        env.record_diagnostic(&error);
                    }
                    (None, Ok(())) => {}
                }
            }
        }
    }
}

pub(crate) fn json_to_val(v: serde_json::Value) -> fshell_core::Val {
    v.into()
}

pub(crate) fn val_to_json(v: &fshell_core::Val) -> serde_json::Value {
    v.into()
}

#[cfg(test)]
mod shell_error_mapping {
    use super::*;

    #[test]
    fn an_engine_error_keeps_its_own_code() {
        let errors = [
            EngineError::VariableNotFound {
                name: "missing".into(),
                span: None,
            },
            EngineError::DivisionByZero { span: None },
            EngineError::MutationNotAllowed {
                message: "cell".into(),
                span: None,
            },
            EngineError::CycleDetected { span: None },
            EngineError::MatchNonExhaustive { span: None },
            EngineError::CapabilityDenied {
                cmd_name: "cmd".into(),
                action: "may not write to `x`".into(),
                grant: None,
                span: None,
            },
            EngineError::Generic {
                message: "message".into(),
                span: None,
            },
        ];
        for error in errors {
            let expected = error.diagnostic().code();
            let message = error.to_string();
            let converted = Diagnostic::from(error);
            assert_eq!(converted.code(), expected, "{message}");
        }
        assert_eq!(
            Diagnostic::from(EngineError::DivisionByZero { span: None }).code(),
            ErrorCode::DivisionByZero
        );
    }
}

#[cfg(test)]
mod pipeline_completion {
    use super::*;
    use crate::execution::{PipelineOutcomes, Slot};

    #[test]
    fn successful_last_stage_overrides_upstream_logical_false() {
        let env = Env::for_command();
        env.options.write().errexit = false;
        let outcomes = PipelineOutcomes::new();
        outcomes.set_stages(2);
        outcomes.record_failure(Slot::Stage(0), PipelineFailure::ConditionFalse);
        outcomes.record_status(Slot::Stage(1), 0);
        let result = pipeline_finalize(&outcomes, Vec::new(), false);
        assert_eq!(
            apply_pipeline_outcome(&env, result).expect("successful pipeline"),
            Flow::Normal
        );
        assert_eq!(env.exit_code(), 0);
    }

    #[test]
    fn pipefail_preserves_upstream_logical_false() {
        let env = Env::for_command();
        env.options.write().errexit = false;
        let outcomes = PipelineOutcomes::new();
        outcomes.set_stages(2);
        outcomes.record_failure(Slot::Stage(0), PipelineFailure::ConditionFalse);
        outcomes.record_status(Slot::Stage(1), 0);
        let result = pipeline_finalize(&outcomes, Vec::new(), true);
        assert_eq!(
            apply_pipeline_outcome(&env, result).expect("logical false"),
            Flow::ConditionFalse
        );
        assert_eq!(env.exit_code(), 1);
    }

    #[test]
    fn logical_false_in_the_last_stage_is_not_success() {
        let env = Env::for_command();
        env.options.write().errexit = false;
        let outcomes = PipelineOutcomes::new();
        outcomes.set_stages(2);
        outcomes.record_status(Slot::Stage(0), 0);
        outcomes.record_failure(Slot::Stage(1), PipelineFailure::ConditionFalse);
        let result = pipeline_finalize(&outcomes, Vec::new(), false);
        assert_eq!(
            apply_pipeline_outcome(&env, result).expect("logical false"),
            Flow::ConditionFalse
        );
        assert_eq!(env.exit_code(), 1);
    }
}
