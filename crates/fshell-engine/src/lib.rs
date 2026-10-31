// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![allow(clippy::result_large_err)]
use fshell_capabilities::CapsRegistry;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::{Expr, FshDiag, FxIndexMap, PromptConfig, ShellError, Stmt, StringPart, Val};
use fshell_hash::FxHashMap;
use miette::SourceSpan;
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
type PosixHandler = Arc<
    dyn Fn(
            String,
            Vec<String>,
            Env,
            bool,
        )
            -> Pin<Box<dyn Future<Output = Result<(i32, Option<Vec<u8>>), EngineError>> + Send>>
        + Send
        + Sync,
>;
static POSIX_HANDLER: fshell_core::RwLock<Option<PosixHandler>> = fshell_core::RwLock::new(None);

pub fn register_posix_handler<F, Fut>(handler: F)
where
    F: Fn(String, Vec<String>, Env, bool) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(i32, Option<Vec<u8>>), EngineError>> + Send + 'static,
{
    let wrapped: PosixHandler = Arc::new(
        move |content: String, args: Vec<String>, env: Env, capture: bool| {
            let fut = handler(content, args, env, capture);
            Box::pin(fut)
                as Pin<Box<dyn Future<Output = Result<(i32, Option<Vec<u8>>), EngineError>> + Send>>
        },
    );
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
pub mod arithmetic;
pub mod background;
pub mod caps;
pub mod completions;
pub mod config;
pub mod frontend;
pub mod login;
pub use completions::{load_completions, save_completions};
pub mod descriptors;
pub mod dispatch;
pub mod exe;
mod function;
pub mod hooks;
pub mod job_control;
pub mod json;
pub mod multicall;
mod patterns;
pub mod profiler;
pub mod prompt;
pub mod reactive;
pub mod read_input;
pub mod scope;
pub mod stdio;
pub mod trace;

pub use eval::external_text;
pub use scope::{ConfigTuiHandler, FnDef, FnTable, LocalScope};
pub use stdio::{StdioPlan, StdioTarget};
pub mod special_vars;

impl From<EngineError> for ShellError {
    fn from(e: EngineError) -> Self {
        let code = match &e {
            EngineError::CapabilityDenied { .. } => ErrorCode::CapabilityDenied,
            EngineError::DivisionByZero { .. } => ErrorCode::RuntimeError,
            EngineError::IoError { .. } => ErrorCode::IoError,
            EngineError::MatchNonExhaustive { .. } => ErrorCode::RuntimeError,
            EngineError::MutationNotAllowed { .. } => ErrorCode::CapabilityDenied,
            EngineError::ParameterExpansion { .. } => ErrorCode::ParameterExpansion,
            EngineError::Parse(_) => ErrorCode::ParseError,
            EngineError::PipelineError { .. } => ErrorCode::PipelineError,
            EngineError::TypeMismatch { .. } => ErrorCode::TypeError,
            EngineError::VariableNotFound { .. } => ErrorCode::RuntimeError,
            EngineError::CycleDetected { .. } => ErrorCode::RuntimeError,
            EngineError::Generic { .. } => ErrorCode::General,
            EngineError::Interrupted { .. } => ErrorCode::Cancelled,
        };
        ShellError::new(code, e.to_string())
    }
}
use fshell_core::RwLock;
use fshell_core::lock::{Condvar, Mutex};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::Notify;
use tokio::sync::mpsc::{Receiver, Sender};
use tokio::sync::watch;
use ustr::ustr;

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
    if std::env::var("FSH_TEST_ENV").is_err()
        && std::env::var("FSH_SESSION_LOG").as_deref() == Ok("1")
    {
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

pub fn is_test_mode() -> bool {
    // Caching via OnceLock is unsafe here because FSH_TEST_ENV is set
    // lazily by setup_test_env() after the first call. Use direct checks.
    if std::env::var("FSH_TEST_ENV").is_ok()
        || std::env::var("CI").is_ok()
        || std::env::var("TERM").as_deref() == Ok("dumb")
        || cfg!(test)
    {
        return true;
    }
    // Integration test binaries live in target/debug/deps/ and are
    // invoked as `.../deps/<name>-<hash>`. The normal `fsh` binary lives
    // in `target/debug/fsh`. Detecting the `deps` path reliably marks
    // `cargo test` integration binaries as test mode even before
    // FSH_TEST_ENV is set (which happens inside setup_test_env()).
    if let Ok(exe) = std::env::current_exe() {
        let s = exe.to_string_lossy();
        if s.contains("/deps/") || s.contains("\\deps\\") {
            return true;
        }
        // Cargo test harness also passes --test-threads or lists test binary name
        // that ends with a hash. Fallback: check args for test harness flags.
        if std::env::args().any(|a| a == "--test" || a.starts_with("--test-threads")) {
            return true;
        }
    }
    false
}

pub fn is_stdout_a_tty() -> bool {
    if is_test_mode() {
        return false;
    }
    use std::io::IsTerminal;
    let guard = SESSION_LOGGER.lock();
    if let Some(logger) = guard.as_ref() {
        return unsafe { libc::isatty(logger.orig_stdout) != 0 };
    }
    std::io::stdout().is_terminal()
}

pub fn is_stderr_a_tty() -> bool {
    if is_test_mode() {
        return false;
    }
    use std::io::IsTerminal;
    let guard = SESSION_LOGGER.lock();
    if let Some(logger) = guard.as_ref() {
        return unsafe { libc::isatty(logger.orig_stderr) != 0 };
    }
    std::io::stderr().is_terminal()
}

pub fn is_interactive_terminal() -> bool {
    if is_test_mode() {
        return false;
    }
    (unsafe { libc::isatty(libc::STDIN_FILENO) == 1 }) && is_stdout_a_tty()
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
pub enum PipelinePayload {
    /// Native structured value stream (fsh typed pipelines).
    Data(Arc<Val>),
    /// Raw unformatted byte stream (POSIX tools, binary streams).
    Bytes(bytes::Bytes),
    /// Diagnostic error marker flowing in-band.
    Structured(FshDiag),
}

impl PipelinePayload {
    /// Convert any payload to its textual representation for display.
    pub fn to_text(&self) -> String {
        match self {
            PipelinePayload::Data(v) => v.to_text(),
            PipelinePayload::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            PipelinePayload::Structured(d) => d.to_string(),
        }
    }
}

pub type PipeStream = Receiver<PipelinePayload>;
pub type PipeSender = Sender<PipelinePayload>;

#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub enum JobStatus {
    Running,
    Suspended,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Job {
    pub id: usize,
    pub pgid: i32,
    pub pids: Vec<i32>,
    #[serde(default)]
    pub last_stage_pid: Option<i32>,
    #[serde(default)]
    pub last_stage_exit_code: Option<i32>,
    pub cmd: String,
    pub status: JobStatus,
    #[serde(default)]
    pub disowned: bool,
    #[serde(skip)]
    pub started_at: Option<std::time::Instant>,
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

#[derive(Debug, Clone)]
pub enum ReactiveEvent {
    TriggerCell(String),
    RegisterCell {
        name: String,
        pipeline: fshell_core::Pipeline,
        tx: watch::Sender<Arc<Vec<Val>>>,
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
    pub corrected: String,
    pub args: Vec<String>,
}

/// Named shell options that control fshell behavior.
/// Read from `config.toml` and toggled at runtime via `setopt`/`unsetopt`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ShellOptions {
    pub autocd: bool,
    pub pipefail: bool,
    pub notify: bool,
    pub status_bar: bool,
    pub notify_threshold: u64,
    pub json_auto_parse: bool,
    pub sandbox_mode: String,
    pub error_format: fshell_render::RenderFormat,
    pub error_color: bool,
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
    pub confirm_destructive: bool,
    pub sandbox_all: bool,
    /// How to choose between the native and POSIX engines.
    #[serde(default)]
    pub interp_mode: frontend::InterpMode,
    /// Print a subtle notice when a line is executed via the POSIX fallback.
    #[serde(default = "default_true")]
    pub posix_fallback_notice: bool,
    /// The shell is reading commands from a person at a terminal (POSIX
    /// `-i`). Set by the REPL; never carried to a child shell, which is not
    /// interactive whatever its parent was.
    #[serde(skip)]
    pub interactive: bool,
}

fn default_true() -> bool {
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
            notify_threshold: 10,
            json_auto_parse: true,
            sandbox_mode: "prompt".into(),
            error_format: fshell_render::RenderFormat::Auto,
            error_color: true,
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
            confirm_destructive: true,
            sandbox_all: false,
            interp_mode: frontend::InterpMode::default(),
            posix_fallback_notice: true,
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
    json_auto_parse,
    error_color,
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
/// 6. `tracked_reads` / `tracked_cells`
/// 7. `options` (ShellOptions — read-mostly, lowest priority)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    Exit,
    Int,
    Term,
    Hup,
    Quit,
    Usr1,
    Usr2,
    Chld,
    Err,
}

impl Signal {
    pub fn from_name(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "EXIT" => Some(Signal::Exit),
            "INT" | "SIGINT" => Some(Signal::Int),
            "TERM" | "SIGTERM" => Some(Signal::Term),
            "HUP" | "SIGHUP" => Some(Signal::Hup),
            "QUIT" | "SIGQUIT" => Some(Signal::Quit),
            "USR1" | "SIGUSR1" => Some(Signal::Usr1),
            "USR2" | "SIGUSR2" => Some(Signal::Usr2),
            "CHLD" | "SIGCHLD" => Some(Signal::Chld),
            "ERR" => Some(Signal::Err),
            _ => None,
        }
    }

    pub fn to_str(&self) -> &'static str {
        match self {
            Signal::Exit => "EXIT",
            Signal::Int => "INT",
            Signal::Term => "TERM",
            Signal::Hup => "HUP",
            Signal::Quit => "QUIT",
            Signal::Usr1 => "USR1",
            Signal::Usr2 => "USR2",
            Signal::Chld => "CHLD",
            Signal::Err => "ERR",
        }
    }
}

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

#[derive(Clone)]
pub struct Env {
    pub scope: scope::Scope,
    pub job_control: job_control::JobControl,
    pub reactive: reactive::Reactivity,
    pub caps: caps::Caps,
    pub hooks: hooks::Hooks,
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
    /// Count of pipeline backpressure events (channel full).
    pub backpressure_count: Arc<AtomicU64>,
    /// Gate: true while sourcing init.fsh at startup.
    /// Set builtin checks this to avoid re-persisting on boot.
    pub is_loading_init_script: Arc<AtomicBool>,
    /// Tracks whether the managed env variable has been modified from its
    /// host-initial state. When false, `run_external` can skip the env var
    /// iteration loop — the child inherits the correct environment via fork().
    pub is_env_modified: Arc<AtomicBool>,
    pub background_count: Arc<AtomicU64>,
    /// Set once when the first bare `NAME=value` auto-declares a variable, so the
    /// "prefer `let`" hint is shown at most once per session.
    pub auto_declare_warned: Arc<std::sync::atomic::AtomicBool>,
    /// PID of the most recent background job (`$!`), or 0 when there is none.
    pub last_bg_pid: Arc<std::sync::atomic::AtomicI32>,
    pub background_notify: Arc<Notify>,
    /// Set while the REPL is executing a command (to distinguish "command is
    /// running, no foreground job" i.e. a builtin from "REPL is idle").
    pub is_command_running: Arc<AtomicBool>,
    pub chat_mode: Arc<Mutex<Option<ChatConfig>>>,
    pub prompt_config: Arc<RwLock<PromptConfig>>,
    pub is_customizer_active: Arc<AtomicBool>,
    pub is_last_stage: bool,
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
    /// How many native function calls enclose this environment.
    pub(crate) call_depth: usize,
    pub is_captured: bool,
    /// When set, a statement's pipeline output is sent here instead of being
    /// written to process stdout. Used to capture the output of a
    /// `$(...)` statement list. Unbounded so a producer never blocks on a
    /// consumer that is not draining yet.
    pub output: Option<tokio::sync::mpsc::UnboundedSender<PipelinePayload>>,
    pub completions: Arc<RwLock<fshell_hash::FxHashMap<String, fshell_core::CommandCompletion>>>,
    pub ast_cache: Arc<RwLock<crate::ast_cache::AstCache>>,
    pub(crate) suggestion_cache: Arc<Mutex<Option<crate::glob::SuggestionCache>>>,
    pub special_vars: Arc<special_vars::SpecialVars>,
    pub posix_traps: Arc<RwLock<FxHashMap<Signal, String>>>,
    /// The POSIX `trap … EXIT` handler, if one is set.
    ///
    /// `EXIT` is not a signal, so it cannot live in [`posix_traps`]: it fires once,
    /// when the shell that set it leaves the script, rather than on a signal.
    pub posix_exit_trap: Arc<RwLock<Option<String>>>,
    /// `set -u` as the POSIX engine tracks it.
    ///
    /// It is deliberately separate from [`ShellOptions::nounset`], whose
    /// default is native's: a POSIX script starts with `-u` off and turns it on
    /// with `set -u`, whatever native's configuration says.
    pub posix_nounset: Arc<AtomicBool>,
    /// Names marked `readonly` by the POSIX engine.
    pub posix_readonly: Arc<RwLock<fshell_hash::FxHashSet<String>>>,
    pub posix_fns: Arc<RwLock<FxHashMap<String, Arc<dyn std::any::Any + Send + Sync>>>>,
    /// This shell execution environment's descriptor table. Clones of an `Env`
    /// share it; a subshell gets a copy (see [`Env::with_descriptors`]).
    pub descriptors: Arc<RwLock<descriptors::DescriptorTable>>,
    pub theme: Arc<RwLock<Arc<fshell_core::theme::Theme>>>,
    pub preview_theme: Arc<RwLock<Option<Arc<fshell_core::theme::Theme>>>>,
    pub profiler: Arc<RwLock<crate::profiler::ProfilerState>>,
    /// Best-effort per-process timing sink. Disabled unless FSH_TRACE_FILE is set.
    pub trace: Arc<crate::trace::TraceSink>,
    /// Explicit trace ancestry for work launched from this environment clone.
    pub trace_context: crate::trace::SpanContext,
    /// Execution mode attached to spans created through this environment.
    pub trace_mode: crate::trace::TraceMode,
    pub temp_files: Arc<Mutex<Vec<tempfile::TempPath>>>,
    pub keybindings: Arc<RwLock<keybindings::KeybindingRegistry>>,
    pub exe_path: Arc<PathBuf>,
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
            .field("is_customizer_active", &self.is_customizer_active)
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

    pub fn ensure_env_populated(&self) {
        let mut vars = lock_vars!(self.vars.write());
        if let Some(Val::Map(map)) = vars.get_mut("env") {
            for (k, v) in std::env::vars() {
                let ukey = ustr::ustr(&k);
                if !map.contains_key(&ukey) {
                    map.insert(ukey, fshell_core::Val::String(v));
                }
            }
        } else {
            let mut env_map =
                fshell_core::FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            for (k, v) in std::env::vars() {
                env_map.insert(ustr::ustr(&k), fshell_core::Val::String(v));
            }
            vars.insert("env".to_string(), fshell_core::Val::Map(env_map));
        }
    }

    pub fn load_universal_vars(&self) {
        if let Some(cfg_dir) = resolve_config_dir() {
            let path = cfg_dir.join("universal.json");
            if path.exists()
                && let Ok(content) = std::fs::read_to_string(&path)
                && let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&content)
            {
                let mut vars = lock_vars!(self.vars.write());
                for (k, v) in map {
                    vars.insert(k, json_to_val(v));
                }
            }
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

    pub fn save_universal_var(&self, name: &str, val: fshell_core::Val) -> Result<(), String> {
        // Update in memory
        {
            let mut vars = lock_vars!(self.vars.write());
            vars.insert(name.to_string(), val.clone());
        }

        // Persist to file
        if let Some(cfg_dir) = ensure_config_dir() {
            let path = cfg_dir.join("universal.json");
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

    pub fn remove_universal_var(&self, name: &str) -> Result<(), String> {
        // Remove from memory
        {
            let mut vars = lock_vars!(self.vars.write());
            vars.remove(name);
        }

        // Remove from file
        if let Some(cfg_dir) = ensure_config_dir() {
            let path = cfg_dir.join("universal.json");
            if path.exists() {
                let mut map = serde_json::Map::new();
                if let Ok(content) = std::fs::read_to_string(&path)
                    && let Ok(serde_json::Value::Object(existing)) = serde_json::from_str(&content)
                {
                    map = existing;
                }
                if map.remove(name).is_some() {
                    let serialized = serde_json::to_string_pretty(&serde_json::Value::Object(map))
                        .map_err(|e| e.to_string())?;
                    std::fs::write(&path, serialized).map_err(|e| e.to_string())?;
                }
            }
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
        invocation
    }

    /// A clone that shares shell state but records status in its own execution
    /// state, for work that runs concurrently with the statement that started
    /// it (a process substitution's child).
    pub fn with_isolated_execution(&self) -> Self {
        let mut clone = self.clone();
        clone.execution = Arc::new(execution::ExecutionState::new(self.exit_code()));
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

    /// Record this stage's failure as an engine-level one.
    ///
    /// Used where the stage knows the failure but has no diagnostic to hand to
    /// the collector — the text travels separately, and may be redirected away or
    /// swallowed by a later stage. The class is what the pipeline's finalizer acts
    /// on, so it is recorded here where the failure happens.
    pub(crate) fn record_hard_stage_failure(&self) {
        if let Some(stage) = &self.stage {
            stage
                .outcomes
                .record_failure(stage.slot, PipelineFailure::Hard(None));
        }
    }

    /// Record this stage's failure.
    ///
    /// The failure travels here and not in the diagnostic's text: the text is
    /// routed, and a redirect may send it to a file or nowhere at all, while
    /// whether the command failed is a fact about the command.
    pub(crate) fn record_stage_failure(&self, diag: FshDiag) {
        if let Some(stage) = &self.stage {
            stage
                .outcomes
                .record_failure(stage.slot, classify_diag(diag));
        }
    }

    /// Record a diagnostic as the last active failure in the shell session.
    pub fn set_last_error(&self, diag: fshell_core::diagnostic::FshDiag) {
        let val = diag.to_val();
        self.execution.set_last_error(diag);
        {
            let mut vars = self.vars.write();
            vars.insert("last_error".to_string(), val.clone());
            vars.insert("err".to_string(), val);
        }
    }

    pub fn set_last_error_with_source(
        &self,
        diag: fshell_core::diagnostic::FshDiag,
        source: String,
        source_name: String,
    ) {
        let diag = diag.with_source(source, source_name);
        self.set_last_error(diag);
    }

    /// Retrieve the most recent diagnostic recorded in the session.
    pub fn get_last_error(&self) -> Option<fshell_core::diagnostic::FshDiag> {
        self.execution.last_error()
    }

    /// Clear the recorded last error.
    pub fn clear_last_error(&self) {
        self.execution.clear_last_error();
    }

    /// Mark the command being evaluated as failed and record its status.
    ///
    /// The status belongs to the stage that reported it: within a pipeline every
    /// stage keeps its own, so an earlier command's failure is visible to
    /// `pipefail` instead of being overwritten by whatever ran last.
    ///
    /// This records the stage's own slot, never `$?`: a stage's status becomes
    /// observable only when the statement finalizer commits it.
    pub fn report_stage_error(&self) {
        self.record_hard_stage_failure();
    }

    /// Record a failure a builtin discovers after its handler returned (in
    /// the task streaming its output), classified as a returned error would
    /// be. The caller sends the returned diagnostic downstream so it reaches
    /// the stage's stderr.
    pub fn record_command_failure(&self, error: ShellError) -> FshDiag {
        let diag = FshDiag::new(builtin_failure(error));
        self.record_stage_failure(diag.clone());
        diag
    }

    pub fn report_stage_error_code(&self, code: i64) {
        self.record_stage_status(code);
    }

    pub fn enforce_capability(&self, cmd_name: &str, action: CapAction) -> Result<(), EngineError> {
        let mut action = action;
        let (allowed, strict_mode) = {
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
            (allowed, strict_mode)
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
        let is_interactive = !is_test_mode() && unsafe { libc::isatty(0) == 1 };

        let is_trusted = IS_TRUSTED_CONTEXT.try_with(|t| *t).unwrap_or(false);

        if is_trusted || !strict_mode {
            // Non-strict mode or trusted context: auto-grant silently, audit trail only
            // But check deny list first — never auto-grant a denied capability
            {
                let caps = self.caps.caps.read();
                if caps.is_denied(&action.to_resource_handle()) {
                    return Err(EngineError::from(format!(
                        "Capability denied: {}",
                        audit_msg
                    )));
                }
            }
            {
                let mut caps = self.caps.caps.write(); // Re-check under write lock — another thread may have already granted
                if !is_action_allowed(&action, cmd_name, &caps) {
                    caps.grant(action.to_resource_handle());
                }
            }
            self.log_audit(format!("{} -> AUTO_GRANTED", audit_msg));
            return Ok(());
        }

        // Strict mode: prompt interactively, otherwise deny
        if is_interactive {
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
                            {
                                let mut caps = self.caps.caps.write(); // Re-check under write lock
                                if !is_action_allowed(&action, cmd_name, &caps) {
                                    caps.grant(action.to_resource_handle());
                                }
                                self.log_audit(format!("{} -> GRANTED_ALWAYS (TUI)", audit_msg));
                                self.persist_caps(&caps);
                                return Ok(());
                            }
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
                eprintln!(
                    "\x1b[1;33m[!] {} is requesting {}.\x1b[0m",
                    cmd_name, audit_msg
                );
                eprintln!("   Active PWD grants do not cover this path/resource.");
                eprintln!("   [g] Grant once  [a] Grant always  [d] Deny (Default)");
                eprint!("   > ");
                let _ = std::io::stderr().flush();
                let mut input = String::new();
                if std::io::stdin().read_line(&mut input).is_ok() {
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
                        let mut caps = self.caps.caps.write();
                        // Re-check under write lock
                        if !is_action_allowed(&action, cmd_name, &caps) {
                            caps.grant(action.to_resource_handle());
                        }
                        eprintln!("\x1b[1;32mGranted always and saved persistently.\x1b[0m");

                        self.persist_caps(&caps);
                        return Ok(());
                    }
                }
            }
        }

        let err_desc = match &action {
            CapAction::ProcessSpawn => {
                if cmd_name == "extract" {
                    "process-spawn capability is required for archive extraction".to_string()
                } else if cmd_name == "echo" {
                    "Spawn process capability is not active".to_string()
                } else {
                    "process-spawn capability is required".to_string()
                }
            }
            CapAction::ReadDir(p) => format!("No read permission granted for path {:?}", p),
            CapAction::WriteDir(p) => {
                if cmd_name == "extract" {
                    format!(
                        "No write permission granted for destination directory {:?}",
                        p
                    )
                } else if cmd_name == "cp" || cmd_name == "mv" {
                    format!("No write permission for {:?}", p)
                } else {
                    format!("No write permission granted for path {:?}", p)
                }
            }
            CapAction::ReadFile(p) => {
                if cmd_name == "extract" {
                    format!("No read permission granted for archive path {:?}", p)
                } else if cmd_name == "cp" {
                    format!("No read permission for {:?}", p)
                } else {
                    format!("No read permission granted for {:?}", p)
                }
            }
            CapAction::WriteFile(p) => format!("No write permission granted for path {:?}", p),
            _ => format!("No permission granted for {}", audit_msg),
        };

        Err(EngineError::CapabilityDenied {
            cmd_name: cmd_name.to_string(),
            action: err_desc,
            span: None,
        })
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
                span: None,
            })
    }

    /// Persist capabilities atomically with restricted permissions.
    fn persist_caps(&self, caps: &fshell_capabilities::CapsRegistry) {
        let home = match std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            Ok(h) => h,
            Err(_) => return,
        };
        let path = std::path::PathBuf::from(home).join(".config/fsh/caps.json");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let lock_path = path.with_extension("lock");
        use std::os::unix::io::AsRawFd;
        if let Ok(lock_file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&lock_path)
        {
            let fd = lock_file.as_raw_fd();
            unsafe {
                libc::flock(fd, libc::LOCK_EX);
            }

            // Read existing caps from disk to merge
            let mut merged_held = caps.held.clone();
            if let Ok(content) = std::fs::read_to_string(&path)
                && let Ok(saved) = serde_json::from_str::<
                    std::collections::HashSet<fshell_core::ResourceHandle>,
                >(&content)
            {
                for h in saved {
                    merged_held.insert(h);
                }
            }

            if let Ok(content) = serde_json::to_string(&merged_held) {
                let tmp_path = path.with_extension("json.tmp");
                if std::fs::write(&tmp_path, &content).is_ok() {
                    let _ =
                        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
                    let _ = std::fs::rename(&tmp_path, &path);
                }
            }

            unsafe {
                libc::flock(fd, libc::LOCK_UN);
            }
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
        if !self.reactive.tracking_active.load(Ordering::Acquire) {
            return;
        }
        let path = self.resolve_path(path);
        if let Some(set) = self.reactive.tracked_reads.write().as_mut() {
            if let Ok(abs_path) = path.canonicalize() {
                set.insert(abs_path);
            } else {
                set.insert(path);
            }
        }
    }

    pub fn track_cell(&self, name: String) {
        if !self.reactive.tracking_active.load(Ordering::Acquire) {
            return;
        }
        if let Some(set) = self.reactive.tracked_cells.write().as_mut() {
            set.insert(name);
        }
    }

    pub fn new() -> Self {
        Self::new_with_trace(crate::trace::TraceSink::disabled())
    }

    /// Construct an interactive/full environment with a caller-owned trace sink.
    pub fn new_with_trace(trace: Arc<crate::trace::TraceSink>) -> Self {
        let (reactive_tx, reactive_rx) = tokio::sync::mpsc::channel(1000);
        let (cap_prompt_tx, cap_prompt_rx) = tokio::sync::mpsc::channel(PIPELINE_CHANNEL_SIZE);
        let exe_path = Arc::new(crate::exe::resolve_exe());
        let initial_cwd = std::env::current_dir()
            .ok()
            .filter(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("/"));
        let env = Env {
            scope: scope::Scope::new(initial_cwd.clone()),
            job_control: job_control::JobControl {
                jobs: Arc::new(RwLock::new(FxHashMap::default())),
                fg_mutex: Arc::new(Mutex::new(None)),
                fg_cvar: Arc::new(Condvar::new()),
                sigint_pending: Arc::new(AtomicBool::new(false)),
                cancellation: Arc::new(AtomicBool::new(false)),
                cancellation_notify: Arc::new(Notify::new()),
                exit_request: Arc::new(Mutex::new(None)),
                finished: Arc::new(Mutex::new(FxHashMap::default())),
            },
            reactive: reactive::Reactivity {
                cells: Arc::new(RwLock::new(FxHashMap::default())),
                tx: Arc::new(reactive_tx),
                pipelines: Arc::new(RwLock::new(FxHashMap::default())),
                deps: Arc::new(RwLock::new(FxHashMap::default())),
                tracked_reads: Arc::new(RwLock::new(None)),
                tracked_cells: Arc::new(RwLock::new(None)),
                tracking_active: Arc::new(AtomicBool::new(false)),
                has_cells: Arc::new(AtomicBool::new(false)),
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
            hooks: hooks::Hooks {
                registry: Arc::new(RwLock::new(FxHashMap::default())),
            },
            prompt: prompt::Prompt {
                git_branch_cache: Arc::new(RwLock::new(None)),
                last_exit_code: Arc::new(RwLock::new(0i64)),
                last_duration: Arc::new(RwLock::new(std::time::Duration::ZERO)),
                last_error: Arc::new(RwLock::new(None)),
                alias_suppressed: Arc::new(AtomicBool::new(false)),
                pending_suggestion: Arc::new(RwLock::new(None)),
                suggestion_deferred: Arc::new(AtomicBool::new(false)),
                edit_suggestion: Arc::new(RwLock::new(None)),
            },
            execution: Arc::new(execution::ExecutionState::new(0)),
            pipeline_job: None,
            is_invocation: false,
            options: Arc::new(RwLock::new(ShellOptions::default())),
            backpressure_count: Arc::new(AtomicU64::new(0)),
            is_loading_init_script: Arc::new(AtomicBool::new(false)),
            is_env_modified: Arc::new(AtomicBool::new(false)),
            auto_declare_warned: Arc::new(AtomicBool::new(false)),
            last_bg_pid: Arc::new(std::sync::atomic::AtomicI32::new(0)),
            background_count: Arc::new(AtomicU64::new(0)),
            background_notify: Arc::new(Notify::new()),
            is_command_running: Arc::new(AtomicBool::new(false)),
            chat_mode: Arc::new(Mutex::new(None)),
            prompt_config: Arc::new(RwLock::new(PromptConfig::default())),
            is_customizer_active: Arc::new(AtomicBool::new(false)),
            is_last_stage: false,
            stdio_plan: None,
            confinement: None,
            stage: None,
            call_depth: 0,
            is_captured: false,
            output: None,
            completions: Arc::new(RwLock::new(fshell_hash::FxHashMap::default())),
            ast_cache: Arc::new(RwLock::new(crate::ast_cache::AstCache::new(64))),
            suggestion_cache: Arc::new(Mutex::new(None)),
            special_vars: Arc::new(special_vars::SpecialVars::new()),
            posix_traps: Arc::new(RwLock::new(FxHashMap::default())),
            posix_exit_trap: Arc::new(RwLock::new(None)),
            posix_nounset: Arc::new(AtomicBool::new(false)),
            posix_readonly: Arc::new(RwLock::new(Default::default())),
            posix_fns: Arc::new(RwLock::new(FxHashMap::default())),
            descriptors: Arc::new(RwLock::new(descriptors::DescriptorTable::standard())),
            theme: Arc::new(RwLock::new(Arc::new(
                fshell_core::theme::Theme::default_theme(),
            ))),
            preview_theme: Arc::new(RwLock::new(None)),
            profiler: Arc::new(RwLock::new(crate::profiler::ProfilerState::new(
                std::env::var("FSH_PROFILE").is_ok(),
            ))),
            trace_context: trace.root_context(),
            trace_mode: crate::trace::TraceMode::Interactive,
            trace,
            temp_files: Arc::new(Mutex::new(Vec::new())),
            keybindings: Arc::new(RwLock::new(keybindings::KeybindingRegistry::new())),
            exe_path,
        };

        // Pre-populate capabilities maps + self vars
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
            let mut process_map =
                fshell_core::FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            process_map.insert(
                ustr::ustr("spawn"),
                Val::Capability(fshell_core::ResourceHandle::ProcessSpawn),
            );
            vars.insert("process".to_string(), Val::Map(process_map));

            let mut net_map =
                fshell_core::FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            net_map.insert(
                ustr::ustr("all"),
                Val::Capability(fshell_core::ResourceHandle::NetworkAll),
            );
            vars.insert("net".to_string(), Val::Map(net_map));
        }

        // Spawn central reactive scheduler only if tokio runtime is active
        let env_clone = env.clone();
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(async move {
                run_reactive_scheduler(env_clone, reactive_rx).await;
            });
        }
        // Load universal variables from universal.json
        env.load_universal_vars();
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
        let env = Env {
            scope: scope::Scope::new(initial_cwd.clone()),
            job_control: job_control::JobControl {
                jobs: Arc::new(RwLock::new(FxHashMap::default())),
                fg_mutex: Arc::new(Mutex::new(None)),
                fg_cvar: Arc::new(Condvar::new()),
                sigint_pending: Arc::new(AtomicBool::new(false)),
                cancellation: Arc::new(AtomicBool::new(false)),
                cancellation_notify: Arc::new(Notify::new()),
                exit_request: Arc::new(Mutex::new(None)),
                finished: Arc::new(Mutex::new(FxHashMap::default())),
            },
            reactive: reactive::Reactivity {
                cells: Arc::new(RwLock::new(FxHashMap::default())),
                tx: Arc::new(tokio::sync::mpsc::channel(1).0),
                pipelines: Arc::new(RwLock::new(FxHashMap::default())),
                deps: Arc::new(RwLock::new(FxHashMap::default())),
                tracked_reads: Arc::new(RwLock::new(None)),
                tracked_cells: Arc::new(RwLock::new(None)),
                tracking_active: Arc::new(AtomicBool::new(false)),
                has_cells: Arc::new(AtomicBool::new(false)),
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
            hooks: hooks::Hooks {
                registry: Arc::new(RwLock::new(FxHashMap::default())),
            },
            prompt: prompt::Prompt {
                git_branch_cache: Arc::new(RwLock::new(None)),
                last_exit_code: Arc::new(RwLock::new(0i64)),
                last_duration: Arc::new(RwLock::new(std::time::Duration::ZERO)),
                last_error: Arc::new(RwLock::new(None)),
                alias_suppressed: Arc::new(AtomicBool::new(false)),
                pending_suggestion: Arc::new(RwLock::new(None)),
                suggestion_deferred: Arc::new(AtomicBool::new(false)),
                edit_suggestion: Arc::new(RwLock::new(None)),
            },
            execution: Arc::new(execution::ExecutionState::new(0)),
            pipeline_job: None,
            is_invocation: false,
            options: Arc::new(RwLock::new(ShellOptions::default())),
            backpressure_count: Arc::new(AtomicU64::new(0)),
            is_loading_init_script: Arc::new(AtomicBool::new(false)),
            is_env_modified: Arc::new(AtomicBool::new(false)),
            auto_declare_warned: Arc::new(AtomicBool::new(false)),
            last_bg_pid: Arc::new(std::sync::atomic::AtomicI32::new(0)),
            background_count: Arc::new(AtomicU64::new(0)),
            background_notify: Arc::new(Notify::new()),
            is_command_running: Arc::new(AtomicBool::new(false)),
            chat_mode: Arc::new(Mutex::new(None)),
            prompt_config: Arc::new(RwLock::new(PromptConfig::default())),
            is_customizer_active: Arc::new(AtomicBool::new(false)),
            is_last_stage: false,
            stdio_plan: None,
            confinement: None,
            stage: None,
            call_depth: 0,
            is_captured: false,
            output: None,
            completions: Arc::new(RwLock::new(fshell_hash::FxHashMap::default())),
            ast_cache: Arc::new(RwLock::new(crate::ast_cache::AstCache::new(64))),
            suggestion_cache: Arc::new(Mutex::new(None)),
            special_vars: Arc::new(special_vars::SpecialVars::new()),
            posix_traps: Arc::new(RwLock::new(FxHashMap::default())),
            posix_exit_trap: Arc::new(RwLock::new(None)),
            posix_nounset: Arc::new(AtomicBool::new(false)),
            posix_readonly: Arc::new(RwLock::new(Default::default())),
            posix_fns: Arc::new(RwLock::new(FxHashMap::default())),
            descriptors: Arc::new(RwLock::new(descriptors::DescriptorTable::standard())),
            theme: Arc::new(RwLock::new(Arc::new(
                fshell_core::theme::Theme::default_theme(),
            ))),
            preview_theme: Arc::new(RwLock::new(None)),
            profiler: Arc::new(RwLock::new(crate::profiler::ProfilerState::new(true))),
            trace_context: trace.root_context(),
            trace_mode: crate::trace::TraceMode::Command,
            trace,
            temp_files: Arc::new(Mutex::new(Vec::new())),
            keybindings: Arc::new(RwLock::new(keybindings::KeybindingRegistry::new())),
            exe_path: Arc::new(crate::exe::resolve_exe()),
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
    pub fn push_scope(&self, local_vars: Arc<RwLock<FxHashMap<String, Val>>>) -> Self {
        let local_vars = match &self.local_vars {
            Some(parent) => Arc::new(scope::LocalScope::child(local_vars, parent.clone())),
            None => Arc::new(scope::LocalScope::new(local_vars)),
        };
        Env {
            scope: scope::Scope {
                local_vars: Some(local_vars),
                vars: self.scope.vars.clone(),
                fns: self.scope.fns.clone(),
                builtins: self.scope.builtins.clone(),
                command_contracts: self.scope.command_contracts.clone(),
                async_builtins: self.scope.async_builtins.clone(),
                aliases: self.scope.aliases.clone(),
                fallback: self.scope.fallback.clone(),
                async_fallback: self.scope.async_fallback.clone(),
                config_tui_handler: self.scope.config_tui_handler.clone(),
                builtins_cache: self.scope.builtins_cache.clone(),
                cwd: self.scope.cwd.clone(),
            },
            job_control: self.job_control.clone(),
            reactive: self.reactive.clone(),
            caps: self.caps.clone(),
            hooks: self.hooks.clone(),
            prompt: self.prompt.clone(),
            execution: self.execution.clone(),
            pipeline_job: self.pipeline_job.clone(),
            is_invocation: self.is_invocation,
            options: self.options.clone(),
            backpressure_count: self.backpressure_count.clone(),
            is_loading_init_script: self.is_loading_init_script.clone(),
            is_env_modified: self.is_env_modified.clone(),
            auto_declare_warned: self.auto_declare_warned.clone(),
            last_bg_pid: self.last_bg_pid.clone(),
            background_count: self.background_count.clone(),
            background_notify: self.background_notify.clone(),
            is_command_running: self.is_command_running.clone(),
            chat_mode: self.chat_mode.clone(),
            prompt_config: self.prompt_config.clone(),
            is_customizer_active: self.is_customizer_active.clone(),
            is_last_stage: self.is_last_stage,
            stdio_plan: self.stdio_plan.clone(),
            confinement: self.confinement.clone(),
            stage: self.stage.clone(),
            call_depth: self.call_depth,
            is_captured: self.is_captured,
            output: self.output.clone(),
            completions: self.completions.clone(),
            ast_cache: self.ast_cache.clone(),
            suggestion_cache: self.suggestion_cache.clone(),
            special_vars: self.special_vars.clone(),
            posix_traps: self.posix_traps.clone(),
            posix_exit_trap: self.posix_exit_trap.clone(),
            posix_nounset: self.posix_nounset.clone(),
            posix_readonly: self.posix_readonly.clone(),
            posix_fns: self.posix_fns.clone(),
            descriptors: self.descriptors.clone(),
            theme: self.theme.clone(),
            preview_theme: self.preview_theme.clone(),
            profiler: self.profiler.clone(),
            trace: self.trace.clone(),
            trace_context: self.trace_context,
            trace_mode: self.trace_mode,
            temp_files: self.temp_files.clone(),
            keybindings: self.keybindings.clone(),
            exe_path: self.exe_path.clone(),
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
        self.command_contracts.write().remove(name);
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
        F: Fn(Option<PipeStream>, Vec<Val>, Env, PipeSender, Option<SourceSpan>) -> Fut
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), ShellError>> + Send + 'static,
    {
        let handler: AsyncBuiltinHandler = Arc::new(move |input, args, env, output, span| {
            Box::pin(handler(input, args, env, output, span))
        });
        self.async_builtins
            .write()
            .insert(name.to_string(), handler);
        self.command_contracts.write().remove(name);
        let mut cache = self.builtins_cache.lock();
        *cache = None;
    }

    /// Register many builtins in a single write-lock acquisition. Dramatically
    /// faster than calling `register_builtin` 70+ times in a row.
    pub fn register_builtins(&self, builtins: Vec<(String, BuiltinHandler)>) {
        let mut reg = self.builtins.write();
        for (name, handler) in builtins {
            self.command_contracts.write().remove(&name);
            reg.insert(name, handler);
        }
        // Invalidate the builtins cache
        let mut cache = self.builtins_cache.lock();
        *cache = None;
    }

    pub fn register_builtin_with_contract(
        &self,
        name: &str,
        handler: BuiltinHandler,
        contract: BuiltinContract,
    ) {
        self.register_builtin(name, handler);
        self.command_contracts.write().insert(name.into(), contract);
    }

    /// Whether the builtin `name` declines this invocation in favour of the
    /// standard utility it shadows, which must exist on the shell's PATH: the
    /// builtin does not implement the arguments, or they read standard input
    /// and no pipeline (`piped`) feeds the command.
    pub fn builtin_declines(&self, name: &str, args: &[Val], piped: bool) -> bool {
        let contract = self.builtin_contract(name);
        let unimplemented = contract.accepts.is_some_and(|accepts| !accepts(args));
        let needs_stdin = !piped && contract.reads_stdin.is_some_and(|reads| reads(args));
        if !unimplemented && !needs_stdin {
            return false;
        }
        let path = self.vars.read().get("PATH").map(Val::to_text);
        crate::eval::is_external_command_at(name, path.as_deref(), &self.cwd())
    }

    /// What the command `name` wants as input. A native command declares it in
    /// its contract; an external utility — and a POSIX function, which reads
    /// like one — reads bytes, so text must reach it exactly as written rather
    /// than framed into records and re-serialized.
    pub fn command_input_preference(&self, name: &str) -> InputPreference {
        let native = self.fns.read().contains_key(name)
            || self.get_alias(name).is_some()
            || self.get_builtin(name).is_some()
            || self.get_async_builtin(name).is_some();
        if native {
            self.builtin_contract(name).input
        } else {
            InputPreference::Bytes
        }
    }

    pub fn builtin_contract(&self, name: &str) -> BuiltinContract {
        if self.fns.read().contains_key(name)
            || self.posix_fns.read().contains_key(name)
            || self.get_alias(name).is_some()
            || (self.get_builtin(name).is_none() && self.get_async_builtin(name).is_none())
        {
            return BuiltinContract::default();
        }
        self.command_contracts
            .read()
            .get(name)
            .copied()
            .unwrap_or_default()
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

    /// Launch the interactive configuration TUI.
    ///
    /// Suspends session logging so the real terminal TTY is available, executes the handler,
    /// and restores the terminal context on exit.
    pub fn run_config_tui(&self) -> Result<(), ShellError> {
        let handler = self.get_config_tui_handler();
        if let Some(h) = handler {
            crate::suspend_session_logging();
            h(self).map_err(|e| ShellError::from(format!("config tui: {e}")))
        } else {
            Err(ShellError::from(
                "config tui: interactive configuration is only available in an interactive REPL session",
            ))
        }
    }
}

pub fn resolve_config_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("FSH_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(xdg).join("fsh"));
    }
    let home = std::env::var("FSH_HOME")
        .ok()
        .or_else(|| std::env::var("HOME").ok())?;
    Some(PathBuf::from(home).join(".config").join("fsh"))
}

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

static CACHED_INIT_FSH: fshell_core::lock::Mutex<Option<(String, std::time::SystemTime)>> =
    fshell_core::lock::Mutex::new(None);

pub async fn load_config_script(env: &Env) -> Result<(), String> {
    let _ = load_completions(env);

    let Some(cfg_dir) = resolve_config_dir() else {
        fshell_core::debug_log!("load_config_script: no config_dir found");
        return Ok(());
    };

    let init_path = cfg_dir.join("init.fsh");

    // Auto-recovery: if init.fsh is empty or fails to read, restore from backup chain.
    if init_path.exists() {
        let should_recover = match std::fs::read_to_string(&init_path) {
            Ok(c) if c.trim().is_empty() => true,
            Err(_) => true,
            _ => false,
        };
        if should_recover {
            let recovered = crate::config::read_with_backup_chain(&init_path);
            if !recovered.is_empty() {
                fshell_core::debug_log!(
                    "load_config_script: init.fsh is empty/corrupt — restoring from backup"
                );
                let _ = std::fs::write(&init_path, &recovered);
            }
        }
    }

    let current_mtime = init_path.metadata().ok().and_then(|m| m.modified().ok());

    fshell_core::debug_log!(
        "load_config_script: init_path={:?} exists={} mtime={:?}",
        init_path,
        init_path.exists(),
        current_mtime
    );

    // Fast path: skip re-parsing if same config dir and same mtime

    {
        let cache = CACHED_INIT_FSH.lock();
        if let Some((ref cached_dir, ref cached_mtime)) = *cache
            && cached_dir == &cfg_dir.to_string_lossy().to_string()
            && Some(*cached_mtime) == current_mtime
        {
            fshell_core::debug_log!("load_config_script: cache hit, skipping re-parse");
            sync_options_map(env)?;
            return Ok(());
        }
    }

    // Sync $options var from ShellOptions BEFORE sourcing init.fsh
    // so user scripts can reference $options.autocd etc.
    sync_options_map(env)?;

    // Source init.fsh under the loading gate (prevents re-persistence)
    if init_path.exists() {
        fshell_core::debug_log!(
            "load_config_script: sourcing init.fsh (is_loading_init_script=true)"
        );
        let path_str = init_path.to_string_lossy().to_string();
        let source_stmt = Stmt::Source {
            path: Expr::String(vec![StringPart::unquoted(path_str)]),
            bash: false,
        };
        env.is_loading_init_script
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let result = {
            let _g = crate::profiler::ProfilerState::guard(
                &env.profiler,
                "source init.fsh",
                crate::profiler::ProfilerCategory::Source,
            );
            eval_stmt(&source_stmt, env, false).await
        };
        env.is_loading_init_script
            .store(false, std::sync::atomic::Ordering::SeqCst);
        fshell_core::debug_log!(
            "load_config_script: init.fsh sourced (is_loading_init_script=false)"
        );
        result.map_err(|e| format!("Failed to source init.fsh: {e}"))?;

        // Re-sync after sourcing (user code may have mutated ShellOptions)
        sync_options_map(env)?;
    }

    if let Some(mtime) = current_mtime {
        let mut cache = CACHED_INIT_FSH.lock();
        *cache = Some((cfg_dir.to_string_lossy().to_string(), mtime));
    }
    Ok(())
}

impl Env {
    /// Populate `$options` map in `env.vars` from `ShellOptions` so fsh scripts can read `$options.autocd` etc.
    pub fn sync_options_map(&self) -> Result<(), String> {
        let snapshot = {
            let opts = self.options.read();
            opts.clone()
        };
        let mut vars = self.vars.write();
        let mut options_map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        snapshot.for_each_bool(|name, val| {
            options_map.insert(ustr(name), Val::Bool(*val));
        });
        options_map.insert(
            ustr("sandbox_mode"),
            Val::String(snapshot.sandbox_mode.clone()),
        );
        let mode_str = match snapshot.suggestion_mode {
            SuggestionMode::Blocking => "blocking",
            SuggestionMode::Deferred => "deferred",
        };
        options_map.insert(ustr("suggestion_mode"), Val::String(mode_str.into()));
        snapshot.for_each_count(|name, val| {
            options_map.insert(ustr(name), Val::Int(val as i64));
        });
        options_map.insert(
            ustr("clear_on_reload"),
            Val::String(snapshot.clear_on_reload.clone()),
        );
        options_map.insert(
            ustr("session_restore"),
            Val::String(snapshot.session_restore.clone()),
        );
        options_map.insert(ustr("theme"), Val::String(snapshot.theme.clone()));
        let disabled_list: Vec<Val> = snapshot
            .disabled_builtins
            .iter()
            .map(|b| Val::String(b.clone()))
            .collect();
        options_map.insert(ustr("disabled_builtins"), Val::List(disabled_list));

        let mut binaries_map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        for (k, v) in &snapshot.command_binaries {
            binaries_map.insert(ustr(k), Val::String(v.clone()));
        }
        options_map.insert(ustr("command_binaries"), Val::Map(binaries_map));

        vars.insert("options".into(), Val::Map(options_map));
        Ok(())
    }
}

/// Populate $options map from ShellOptions so fsh scripts can read $options.autocd etc.
fn sync_options_map(env: &Env) -> Result<(), String> {
    env.sync_options_map()
}

/// Core wait logic shared by sync and async waiters.
/// Returns the exit code (0-255 or 128+signal). Handles job table, vars["?"],
/// last_exit_code with pipefail/is_last_stage semantics, and terminal restore.
fn wait_for_job_inner(
    env: &Env,
    pid: i32,
    job_id: usize,
    cmd_str: &str,
    restore_terminal: bool,
    defer_foreground_clear: bool,
) -> i32 {
    let w_if_stopped = |status: i32| (status & 0xff) == 0x7f;
    let w_if_signaled = |status: i32| {
        let termsig = status & 0x7f;
        termsig != 0 && termsig != 0x7f
    };
    let w_if_exited = |status: i32| (status & 0x7f) == 0;
    let debug_fg = std::env::var("FSH_DEBUG_FG").is_ok();

    let restore_term = || {
        if restore_terminal {
            if debug_fg {
                eprintln!(
                    "[FSH_DEBUG_FG] waiter: restoring terminal to shell pgid={}",
                    unsafe { libc::getpgrp() }
                );
            }
            unsafe {
                libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                libc::tcsetpgrp(libc::STDIN_FILENO, libc::getpgrp());
                libc::signal(libc::SIGTTOU, libc::SIG_DFL);
            }
        }
    };

    loop {
        let mut status = 0;
        if debug_fg {
            eprintln!("[FSH_DEBUG_FG] waiter: calling waitpid for pid={}", pid);
        }
        let res = unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED) };
        if debug_fg {
            eprintln!(
                "[FSH_DEBUG_FG] waiter: waitpid returned res={}, status={}",
                res, status
            );
        }
        if res < 0 {
            let error = std::io::Error::last_os_error();
            if debug_fg {
                eprintln!(
                    "[FSH_DEBUG_FG] waiter: waitpid error errno={:?}, cleaning up",
                    error.raw_os_error()
                );
            }
            match error.raw_os_error() {
                // A signal (SIGWINCH, another child's SIGCHLD, SIGTSTP, ...)
                // interrupted the wait. The child's state is unchanged, so the
                // wait must be retried rather than reported as an exit.
                Some(libc::EINTR) => continue,
                // The child was already reaped by another waiter (a `kill`
                // reaper, `fg`/`bg`, or the process-group waiter). Its status is
                // not observable here, so do not fabricate one: drop this
                // stage's bookkeeping and leave the recorded exit code alone.
                Some(libc::ECHILD) => {
                    restore_term();
                    let mut jobs = lock_jobs!(env.job_control.jobs.write());
                    jobs.retain(|k, _| *k != pid);
                    drop(jobs);
                    if !defer_foreground_clear {
                        let _ = env.clear_foreground(job_id);
                    }
                    return env.recorded_stage_status().unwrap_or(0) as i32;
                }
                _ => {}
            }
            restore_term();
            let mut jobs = lock_jobs!(env.job_control.jobs.write());
            jobs.retain(|k, _| *k != pid);
            drop(jobs);
            let exit_code = 1;
            // The stage records its own status; arbitration is the finalizer's.
            env.record_stage_status(exit_code as i64);
            return exit_code;
        }
        if w_if_stopped(status) {
            let stopsig = (status >> 8) & 0xff;
            if debug_fg {
                eprintln!("[FSH_DEBUG_FG] waiter: child stopped by signal {}", stopsig);
            }
            restore_term();
            let mut jobs = lock_jobs!(env.job_control.jobs.write());
            let (pgid, disowned) = jobs
                .get(&pid)
                .map(|job| (job.pgid, job.disowned))
                .unwrap_or((pid, false));
            let already_reported = jobs
                .values()
                .any(|job| job.pgid == pgid && job.status == JobStatus::Suspended);
            for job in jobs.values_mut().filter(|job| job.pgid == pgid) {
                job.status = JobStatus::Suspended;
            }
            if !disowned && !already_reported {
                println!("\n[{}] + Suspended {}", job_id, cmd_str);
            }
            if !disowned && !defer_foreground_clear {
                let _ = env.clear_foreground(job_id);
            }
            return 0;
        } else if w_if_exited(status) || w_if_signaled(status) {
            let exit_code = {
                if w_if_exited(status) {
                    let code = (status >> 8) & 0xff;
                    if debug_fg {
                        eprintln!("[FSH_DEBUG_FG] waiter: child exited with code {}", code);
                    }
                    code
                } else {
                    let sig = status & 0x7f;
                    if debug_fg {
                        eprintln!("[FSH_DEBUG_FG] waiter: child terminated by signal {}", sig);
                    }
                    128 + sig
                }
            };
            restore_term();
            let (elapsed_secs, was_disowned) = {
                let jobs = lock_jobs!(env.job_control.jobs.read());
                jobs.get(&pid)
                    .map(|j| {
                        (
                            j.started_at.map(|t| t.elapsed().as_secs()).unwrap_or(0),
                            j.disowned,
                        )
                    })
                    .unwrap_or((0, false))
            };
            let mut jobs = lock_jobs!(env.job_control.jobs.write());
            let is_last_stage = jobs
                .get(&pid)
                .is_some_and(|job| job.last_stage_pid == Some(pid));
            if is_last_stage && let Some(pgid) = jobs.get(&pid).map(|job| job.pgid) {
                for job in jobs.values_mut().filter(|job| job.pgid == pgid) {
                    job.last_stage_exit_code = Some(exit_code);
                }
            }
            jobs.retain(|k, _| *k != pid);
            drop(jobs);
            let is_foreground = *env.job_control.fg_mutex.lock() == Some(job_id);
            if !defer_foreground_clear {
                let _ = env.clear_foreground(job_id);
            }
            if !is_foreground && !was_disowned {
                let (do_notify, threshold) = {
                    let opts = env.options.read();
                    (opts.notify, opts.notify_threshold)
                };
                if do_notify && elapsed_secs >= threshold {
                    eprintln!("\n[{}] Done\t{} (exit {})", job_id, cmd_str, exit_code);
                    // Terminal bell for desktop notification fallback
                    eprint!("\x07");
                    let _ = std::io::Write::flush(&mut std::io::stderr());
                }
            }
            // The stage records its own status; `pipefail` arbitration belongs to
            // the finalizer, which can see every stage instead of the last writer.
            env.record_stage_status(exit_code as i64);
            return exit_code;
        }
    }
}

/// Spawn a blocking task to wait for a child process with full job-control semantics.
/// When `restore_terminal` is true, the task restores terminal ownership to the shell's
/// own process group when the child stops or exits (required for interactive/TUI jobs).
pub fn spawn_job_waiter(
    env: Env,
    cmd_str: String,
    pid: i32,
    job_id: usize,
    restore_terminal: bool,
) {
    tokio::task::spawn_blocking(move || {
        wait_for_job_inner(&env, pid, job_id, &cmd_str, restore_terminal, false);
    });
}

/// Wait for a resumed multi-process pipeline as one job. A negative `waitpid`
/// target selects every child in the process group, so the foreground job stays
/// active until all stages exit or the whole job stops again.
pub fn spawn_job_group_waiter(env: Env, pgid: i32, job_id: usize, foreground: bool) {
    tokio::task::spawn_blocking(move || {
        let last_stage_pid = env
            .job_control
            .jobs
            .read()
            .values()
            .find(|job| job.id == job_id)
            .and_then(|job| job.last_stage_pid);
        let mut last_stage_code = env
            .job_control
            .jobs
            .read()
            .values()
            .find(|job| job.id == job_id)
            .and_then(|job| job.last_stage_exit_code);
        loop {
            let mut status = 0;
            // SAFETY: waitpid is called for the shell's direct children in this
            // process group and writes status to a valid stack slot.
            let pid = unsafe { libc::waitpid(-pgid, &mut status, libc::WUNTRACED) };
            if pid < 0 {
                if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                let _ = env.clear_foreground(job_id);
                return;
            }

            let stopped = (status & 0xff) == 0x7f;
            let exited = (status & 0x7f) == 0;
            let mut jobs = env.job_control.jobs.write();
            if stopped {
                if let Some(job) = jobs.get_mut(&pid) {
                    job.status = JobStatus::Suspended;
                }
                let group_stopped = jobs
                    .values()
                    .filter(|job| job.pgid == pgid)
                    .all(|job| job.status == JobStatus::Suspended);
                drop(jobs);
                if group_stopped {
                    let _ = env.clear_foreground(job_id);
                    return;
                }
                continue;
            }

            if exited || (status & 0x7f) != 0 {
                let code = if exited {
                    (status >> 8) & 0xff
                } else {
                    128 + (status & 0x7f)
                };
                if Some(pid) == last_stage_pid {
                    last_stage_code = Some(code);
                }
                jobs.remove(&pid);
                let group_finished = !jobs.values().any(|job| job.pgid == pgid);
                drop(jobs);
                if group_finished {
                    if foreground {
                        env.record_stage_status(last_stage_code.unwrap_or(code) as i64);
                    }
                    let _ = env.clear_foreground(job_id);
                    return;
                }
                continue;
            }
            drop(jobs);
        }
    });
}

/// Synchronous (blocking) wait for a child. Called from within a `spawn_blocking`
/// context so it does not block the async executor. Returns exit code.
pub fn wait_for_job_sync(
    env: &Env,
    pid: i32,
    job_id: usize,
    cmd_str: &str,
    restore_terminal: bool,
) -> i32 {
    wait_for_job_inner(env, pid, job_id, cmd_str, restore_terminal, false)
}

/// Wait for one child in a foreground pipeline without clearing the pipeline's
/// shared foreground-job marker. The pipeline executor clears it after all
/// stages have joined.
pub fn wait_for_pipeline_stage_sync(env: &Env, pid: i32, job_id: usize, cmd_str: &str) -> i32 {
    wait_for_job_inner(env, pid, job_id, cmd_str, false, true)
}

fn forward_signal(env: &Env, signal: libc::c_int) {
    let fg_job = { env.foreground_job() };
    if let Some(job_id) = fg_job {
        let pgid = {
            let jobs = lock_jobs!(env.job_control.jobs.read());
            jobs.iter()
                .find(|(_, j)| j.id == job_id)
                .map(|(_, j)| j.pgid)
        };
        if let Some(pgid) = pgid {
            unsafe {
                libc::kill(-pgid, signal);
            }
        }
    }
}

pub fn setup_signal_handlers(env: Env) {
    tokio::spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigint = match signal(SignalKind::interrupt()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGINT handler: {}", e);
                return;
            }
        };
        let mut sigtstp = match signal(SignalKind::from_raw(libc::SIGTSTP)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGTSTP handler: {}", e);
                return;
            }
        };
        let mut sigterm = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGTERM handler: {}", e);
                return;
            }
        };
        let mut sigquit = match signal(SignalKind::quit()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGQUIT handler: {}", e);
                return;
            }
        };
        let mut sighup = match signal(SignalKind::hangup()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGHUP handler: {}", e);
                return;
            }
        };
        let mut sigchld = match signal(SignalKind::child()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGCHLD handler: {}", e);
                return;
            }
        };
        let mut sigwinch = match signal(SignalKind::window_change()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGWINCH handler: {}", e);
                return;
            }
        };
        let mut sigusr1 = match signal(SignalKind::user_defined1()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGUSR1 handler: {}", e);
                return;
            }
        };
        let mut sigusr2 = match signal(SignalKind::user_defined2()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Failed to register SIGUSR2 handler: {}", e);
                return;
            }
        };
        'signal_loop: loop {
            if env.job_control.cancellation.load(Ordering::Acquire) {
                break;
            }
            // NOTE: tokio::select! polls branches in order of declaration.
            // This priority ordering is intentional: SIGINT is prioritized
            // over other signals like SIGTSTP or SIGTERM to ensure quick interactive responsiveness.
            tokio::select! {
                _ = sigint.recv() => {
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
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sigint", &env_clone).await;
                    });
                }
                _ = sigwinch.recv() => {
                    forward_signal(&env, libc::SIGWINCH);
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sigwinch", &env_clone).await;
                    });
                }
                _ = sigtstp.recv() => {
                    let fg_job = { env.foreground_job() };
                    if fg_job.is_some() {
                        forward_signal(&env, libc::SIGTSTP);
                    } else if !env.is_command_running.load(Ordering::Relaxed)
                        && env.background_count.load(Ordering::Relaxed) == 0
                    {
                        unsafe { libc::raise(libc::SIGSTOP); }
                    } else if env.is_command_running.load(Ordering::Relaxed) {
                        // Builtin running in-process: abort it (can't suspend+resume)
                        env.request_pipeline_interrupt();
                    }
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sigtstp", &env_clone).await;
                    });
                }
                _ = sigterm.recv() => {
                    forward_signal(&env, libc::SIGTERM);
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sigterm", &env_clone).await;
                    });
                    env.request_shell_cancellation();
                    break 'signal_loop;
                }
                _ = sigquit.recv() => {
                    forward_signal(&env, libc::SIGQUIT);
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sigquit", &env_clone).await;
                    });
                    env.request_shell_cancellation();
                    break 'signal_loop;
                }
                _ = sighup.recv() => {
                    forward_signal(&env, libc::SIGHUP);
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sighup", &env_clone).await;
                    });
                    env.request_shell_cancellation();
                    break 'signal_loop;
                }
                _ = sigchld.recv() => {
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sigchld", &env_clone).await;
                    });
                }
                _ = sigusr1.recv() => {
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sigusr1", &env_clone).await;
                    });
                }
                _ = sigusr2.recv() => {
                    let env_clone = env.clone();
                    tokio::spawn(async move {
                        run_hooks("sigusr2", &env_clone).await;
                    });
                }
            }
        }
    });
}

#[allow(clippy::result_large_err)]
pub type BuiltinHandler = Arc<
    dyn Fn(
            Option<PipeStream>,
            Vec<Val>,
            &Env,
            PipeSender,
            Option<SourceSpan>,
        ) -> Result<(), ShellError>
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
            Option<SourceSpan>,
        ) -> Pin<Box<dyn Future<Output = Result<(), ShellError>> + Send>>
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
    /// statement continues with `status` instead of unwinding.
    Reported {
        status: i64,
    },
    /// The engine failed. The diagnostic is carried when there is one to show.
    ///
    /// A stage records the class whether or not its diagnostic text ever reached
    /// the collector: routing and consumption move diagnostics around without
    /// changing what happened, so classification must not depend on arrival.
    Hard(Option<fshell_core::FshDiag>),
}

impl PipelineFailure {
    /// The status this failure leaves behind.
    ///
    /// A reported failure carries the command's own status. Everything else is a
    /// plain failure, except that a hard error still keeps whatever status its
    /// diagnostic named.
    pub(crate) fn status(&self) -> i64 {
        match self {
            PipelineFailure::ConditionFalse => 1,
            PipelineFailure::Reported { status } => *status,
            PipelineFailure::Hard(Some(diag)) => diag.reported_status().unwrap_or(1),
            PipelineFailure::Hard(None) => 1,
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
}

/// Remember a hard failure, preferring one that can be shown to the user.
///
/// A later diagnostic-bearing failure replaces an earlier one, but a failure
/// recorded without its diagnostic never replaces one that has text: the class is
/// the same either way, and only one of them can be rendered.
fn note_hard(last_hard: &mut Option<PipelineFailure>, failure: &PipelineFailure) {
    match (last_hard.as_ref(), failure) {
        (Some(PipelineFailure::Hard(Some(_))), PipelineFailure::Hard(None)) => {}
        (_, PipelineFailure::Hard(_)) => *last_hard = Some(failure.clone()),
        _ => {}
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
    for failure in &failures {
        match failure {
            PipelineFailure::ConditionFalse => saw_condition_false = true,
            PipelineFailure::Reported { status } => last_reported = Some(*status),
            PipelineFailure::Hard(_) => note_hard(&mut last_hard, failure),
        }
    }
    // A failure recorded by a stage keeps its class even when the diagnostic's
    // text never reached the collector.
    for stage in &stages {
        match stage.failure() {
            Some(PipelineFailure::ConditionFalse) => saw_condition_false = true,
            Some(PipelineFailure::Reported { status }) => last_reported = Some(*status),
            Some(failure @ PipelineFailure::Hard(_)) => note_hard(&mut last_hard, failure),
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
            PipelineFailure::Reported { status } => last_reported = Some(*status),
            failure @ PipelineFailure::Hard(_) => note_hard(&mut last_hard, failure),
        }
        exit_code = exit_code.max(1);
    }

    let failure = if last_hard.is_some() {
        last_hard
    } else if let Some(status) = last_reported {
        Some(PipelineFailure::Reported { status })
    } else if saw_condition_false {
        Some(PipelineFailure::ConditionFalse)
    } else {
        None
    };
    PipelineOutcome { exit_code, failure }
}

/// Apply a finalized pipeline outcome to shell control flow.
///
/// This is deliberately the only engine-level conversion from pipeline
/// failures to `Flow`/`EngineError`. Callers may render the returned error at
/// their UI boundary, but the pipeline evaluator never renders diagnostics
/// while it is still collecting stage results.
pub(crate) fn apply_pipeline_outcome(
    env: &Env,
    outcome: PipelineOutcome,
) -> Result<Flow, EngineError> {
    env.set_exit_code(outcome.exit_code);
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
        Some(PipelineFailure::Hard(Some(diag))) => Err(engine_error_from_diag(&diag)),
        // The class was recorded without its diagnostic: the failure still
        // aborts, it simply has no text of its own to show.
        Some(PipelineFailure::Hard(None)) => Err(EngineError::PipelineError {
            message: "a pipeline stage failed".to_string(),
            span: None,
        }),
        None => Ok(Flow::Normal),
    }
}

/// Recover an `EngineError` from a hard stage diagnostic. Prefers the typed
/// error carried by the report; falls back to a generic error carrying the
/// rendered message.
pub(crate) fn engine_error_from_diag(diag: &fshell_core::FshDiag) -> EngineError {
    if let Some(e) = diag.report.downcast_ref::<EngineError>() {
        return e.clone();
    }
    EngineError::PipelineError {
        message: diag.report.to_string(),
        span: None,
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
fn normalize_hook_event(event: &str) -> Option<String> {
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

/// True iff the given `FshDiag` represents a logical `false` condition
/// (exit 1, no error line), regardless of whether it was wrapped as a
/// `ShellError::ConditionFalse`. Centralizes the only place where the
/// false-vs-hard-error distinction is made so collectors and `&&`/`||`
/// don't string-match.
#[allow(clippy::result_large_err)]
pub fn is_condition_false_diag(diag: &fshell_core::FshDiag) -> bool {
    diag.is_condition_false()
}

/// A builtin that returns an error about the world it acted on has failed
/// *as a command*: like any utility it leaves a status (2 for a usage error, 1
/// otherwise) and its message is a diagnostic on its own stderr, so
/// `2>/dev/null` silences it and the script carries on. An error of an
/// engine class ([`ErrorCode::is_engine_failure`]) stays the shell's failure.
pub(crate) fn builtin_failure(mut error: ShellError) -> ShellError {
    if error.exit_status.is_none() && !error.is_condition_false() && !error.code.is_engine_failure()
    {
        error.exit_status = Some(match error.code {
            ErrorCode::TypeErrorArgCount
            | ErrorCode::InvalidArgument
            | ErrorCode::MissingArgument => 2,
            _ => 1,
        });
    }
    error
}

/// Classify a stage diagnostic into the failure it represents.
///
/// This is the one place that decides what a stage's failure means:
///
/// * logical `false` is silent and yields status 1;
/// * a *reported* failure (a command that could not be found) is an observation
///   about the command, which the shell prints and carries on from;
/// * anything else is an engine-level error, which aborts the statement.
pub(crate) fn classify_diag(diag: fshell_core::FshDiag) -> PipelineFailure {
    if is_condition_false_diag(&diag) {
        return PipelineFailure::ConditionFalse;
    }
    if let Some(status) = diag.reported_status() {
        return PipelineFailure::Reported { status };
    }
    PipelineFailure::Hard(Some(diag))
}

/// Print a stage diagnostic where routing sent it.
///
/// Only *reported* failures print here. A command that could not be found says
/// so on the shell's stderr — and suppressing that is exactly what `2>/dev/null`
/// is for — while an engine-level error is the shell's own report, rendered by
/// whoever handles the abort. Either way the failure is already recorded in the
/// pipeline's ledger, so the text can go anywhere, including nowhere.
pub(crate) fn render_stage_diag(env: &Env, diag: &fshell_core::FshDiag) {
    if diag.reported_status().is_none() {
        return;
    }
    let config = {
        let opts = env.options.read();
        fshell_render::RenderConfig {
            format: opts.error_format,
            color: fshell_render::stderr_color_enabled(opts.error_color),
            // Match the surface the message lands on: an interactive shell
            // renders compactly, a script or a pipe gets the full block.
            is_interactive: std::io::IsTerminal::is_terminal(&std::io::stderr()),
        }
    };
    let rendered = fshell_render::render(diag.clone(), None, "", &config);
    eprintln!("{rendered}");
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
pub async fn run_hooks(event: &str, env: &Env) {
    let already_running = IS_RUNNING_HOOK.with(|f| f.get());
    if already_running {
        return;
    }
    IS_RUNNING_HOOK.with(|f| f.set(true));

    let hook_names = get_hooks(event, env);
    for fn_name in hook_names {
        let fn_body = {
            let fns = lock_fns!(env.fns.read());
            fns.get(&fn_name).cloned()
        };
        if let Some(def) = fn_body {
            if !def.params.is_empty() {
                eprintln!(
                    "hook '{}' ignored: function '{}' takes parameters",
                    event, fn_name
                );
                continue;
            }
            let hook_env = env.clone();
            for stmt in &def.body {
                if let Err(e) = eval_stmt(stmt, &hook_env, false).await {
                    eprintln!("hook '{}' ({}): {}", event, fn_name, e);
                }
            }
        } else if let Some(builtin) = env.get_builtin(&fn_name) {
            let (tx, _rx) = tokio::sync::mpsc::channel(100);
            if let Err(e) = builtin(None, vec![], env, tx, None) {
                eprintln!("hook '{}' ({}): {}", event, fn_name, e);
            }
        } else {
            eprintln!("hook '{}' ignored: function '{}' not found", event, fn_name);
        }
    }

    IS_RUNNING_HOOK.with(|f| f.set(false));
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
            Option<SourceSpan>,
        ) -> Result<(), ShellError>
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
            Option<SourceSpan>,
        ) -> Pin<Box<dyn Future<Output = Result<(), ShellError>> + Send>>
        + Send
        + Sync,
>;

// Extracted modules
pub mod compat;
pub mod contracts;
pub use contracts::{BuiltinContract, InputPreference};
pub mod eval;
pub mod format;
pub mod glob;
pub mod handoff;
pub mod pipeline;
pub mod suggestions;
#[cfg(test)]
pub mod tests;
pub mod word;

pub use eval::{
    ExprOutcome, eval_expr, eval_expr_flow, eval_stmt, get_path_executables,
    get_path_executables_at, invalidate_path_cache, is_external_command, is_external_command_at,
    is_external_command_cached, is_external_command_cached_at, normalize_path_for_cwd,
    prefetch_path_cache, refresh_path_cache_blocking, resolve_cached_command_path,
    resolve_cached_command_path_at, warmup_path_cache,
};
pub use format::{cmp_vals, format_expr, format_pipeline};
pub use glob::expand_globs;
pub use pipeline::{
    collect_pipeline, execute_pipeline, populate_env_from_host, run_script, run_statements,
    spawn_pipeline_stream,
};
pub use suggestions::{get_suggested_command, is_script_trusted, parse_json_value};

pub(crate) use eval::{
    PATH_CACHE, expand_alias_with_args, render_bar_chart, render_table, run_boundary_operator,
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

    /// Set a shell variable without exporting to the environment.
    pub fn set_shell_var(&self, key: &str, val: Val) {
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
                    fshell_core::FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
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
async fn trigger_eval(
    name: &str,
    cells: &FxHashMap<String, (fshell_core::Pipeline, watch::Sender<Arc<Vec<Val>>>)>,
    deps: &mut FxHashMap<String, std::collections::HashSet<String>>,
    watched_paths: &mut FxHashMap<String, std::collections::HashSet<PathBuf>>,
    watchers: &mut FxHashMap<String, notify::RecommendedWatcher>,
    env: &Env,
) {
    use notify::Watcher;

    let (pipeline, tx) = match cells.get(name) {
        Some(c) => c,
        None => return,
    };

    let env_clone = env.clone();
    *env_clone.reactive.tracked_reads.write() = Some(std::collections::HashSet::new());
    *env_clone.reactive.tracked_cells.write() = Some(std::collections::HashSet::new());
    env_clone
        .reactive
        .tracking_active
        .store(true, Ordering::Release);

    match collect_pipeline(pipeline, &env_clone).await {
        Ok(vals) => {
            let _ = tx.send(Arc::new(vals));
        }
        Err(error) => {
            // Keep the last successful snapshot visible. A transient failure
            // must be observable as a structured diagnostic, not as an empty
            // value that looks like a legitimate query result.
            env.set_last_error(FshDiag::new(error));
        }
    }

    env_clone
        .reactive
        .tracking_active
        .store(false, Ordering::Release);
    let tracked_paths = env_clone
        .reactive
        .tracked_reads
        .write()
        .take()
        .unwrap_or_default();
    let tracked_cells = env_clone
        .reactive
        .tracked_cells
        .write()
        .take()
        .unwrap_or_default();

    deps.insert(name.to_string(), tracked_cells);

    if !watchers.contains_key(name) {
        let trigger_tx = env.reactive.tx.clone();
        let cell_name = name.to_string();
        if let Ok(w) = notify::RecommendedWatcher::new(
            move |res: Result<notify::Event, notify::Error>| {
                if res.is_ok() {
                    let _ = trigger_tx.blocking_send(ReactiveEvent::TriggerCell(cell_name.clone()));
                }
            },
            notify::Config::default(),
        ) {
            watchers.insert(name.to_string(), w);
        }
    }

    if let Some(w) = watchers.get_mut(name) {
        let old_paths = watched_paths.entry(name.to_string()).or_default();
        for path in old_paths.iter() {
            if !tracked_paths.contains(path) {
                let _ = w.unwatch(path);
            }
        }
        for path in tracked_paths.iter() {
            if !old_paths.contains(path) {
                let _ = w.watch(path, notify::RecursiveMode::NonRecursive);
            }
        }
        *old_paths = tracked_paths;
    }
}

pub async fn run_reactive_scheduler(env: Env, mut rx: tokio::sync::mpsc::Receiver<ReactiveEvent>) {
    #[allow(clippy::type_complexity)]
    let mut cells: FxHashMap<String, (fshell_core::Pipeline, watch::Sender<Arc<Vec<Val>>>)> =
        FxHashMap::default();
    let mut deps: FxHashMap<String, std::collections::HashSet<String>> = FxHashMap::default();
    let mut watchers: FxHashMap<String, notify::RecommendedWatcher> = FxHashMap::default();
    let mut watched_paths: FxHashMap<String, std::collections::HashSet<PathBuf>> =
        FxHashMap::default();

    while let Some(event) = rx.recv().await {
        if env.job_control.cancellation.load(Ordering::Acquire) {
            break;
        }
        let mut dirty = std::collections::HashSet::new();

        match event {
            ReactiveEvent::RegisterCell { name, pipeline, tx } => {
                cells.insert(name.clone(), (pipeline, tx));
                dirty.insert(name.clone());
            }
            ReactiveEvent::TriggerCell(name) => {
                dirty.insert(name.clone());
            }
        }

        // Drain all pending events to avoid losing events under load
        while let Ok(next_event) = rx.try_recv() {
            match next_event {
                ReactiveEvent::RegisterCell { name, pipeline, tx } => {
                    cells.insert(name.clone(), (pipeline, tx));
                    dirty.insert(name.clone());
                }
                ReactiveEvent::TriggerCell(name) => {
                    dirty.insert(name.clone());
                }
            }
        }

        let all_names: std::collections::HashSet<String> = cells.keys().cloned().collect();
        let order = match topological_sort(&all_names, &deps) {
            Ok(o) => o,
            Err(_) => {
                eprintln!("\x1b[1;31mReactive cell cycle detected — skipping evaluation.\x1b[0m");
                continue;
            }
        };

        let mut affected = std::collections::HashSet::new();
        for d in &dirty {
            affected.insert(d.clone());
        }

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
                trigger_eval(
                    node,
                    &cells,
                    &mut deps,
                    &mut watched_paths,
                    &mut watchers,
                    &env,
                )
                .await;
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
