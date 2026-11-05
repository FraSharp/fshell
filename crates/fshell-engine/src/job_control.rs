// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::lock::{Condvar, Mutex, RwLock};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::jobs::JobTable;

/// Serializes descriptor creation with child launches where the platform
/// cannot create a close-on-exec pipe atomically.
///
/// On macOS `pipe` and `fcntl(FD_CLOEXEC)` are two calls; a child launched by
/// another thread between them inherits the pipe end, and an inherited write
/// end keeps a pipeline's reader from ever seeing end of file. The shell's own
/// pipe creation and launch paths take this lock; Linux uses `pipe2` and needs
/// none. Launches elsewhere (helper subprocesses of builtins, the editor) do
/// not create shell pipes and are not serialized.
pub fn launch_guard() -> Option<fshell_core::lock::MutexGuard<'static, ()>> {
    static LAUNCH: Mutex<()> = Mutex::new(());
    (!cfg!(target_os = "linux")).then(|| LAUNCH.lock())
}

/// Places an external command in process group `pgid` (0 = its own group) and,
/// when `take_terminal` is set, makes the child claim the controlling terminal
/// before `exec`.
///
/// Only the terminal handoff installs a `pre_exec` hook. Any hook forces std to
/// `fork`, and forking a multithreaded process is unsafe on macOS: a child
/// forked while another thread is inside a libSystem one-time initialiser
/// (libnotify, XPC) is killed in its atfork handler before `exec`. Without a
/// hook std uses `posix_spawn`, which already starts the child with an empty
/// signal mask, default SIGPIPE and default dispositions for every caught
/// signal — everything the hook used to reset by hand.
pub fn configure_child_launch(cmd: &mut std::process::Command, pgid: i32, take_terminal: bool) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(pgid);
    if take_terminal {
        // SAFETY: runs between fork and exec; only async-signal-safe calls.
        // The child claims the terminal itself so it can never read the tty
        // before the parent-side `tcsetpgrp` lands.
        unsafe {
            cmd.pre_exec(|| {
                let mut set = std::mem::zeroed::<libc::sigset_t>();
                libc::sigemptyset(&mut set);
                libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
                libc::signal(libc::SIGCHLD, libc::SIG_DFL);
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                libc::tcsetpgrp(libc::STDIN_FILENO, libc::getpid());
                libc::signal(libc::SIGTTOU, libc::SIG_DFL);
                Ok(())
            });
        }
    }
}

/// Shared process-group and terminal ownership for the external processes in
/// one foreground pipeline. The pipeline executor owns the context; bridge
/// stages use `launch` to join the same group while the executor restores the
/// terminal after every stage has completed.
///
/// The group is the first launched process's: its pid is the group id, and a
/// group exists only while a member does. Stages launch whenever they reach a
/// utility — a builtin handing a call over, a function body running several —
/// so the leader is never reaped by its stage: the stage observes its exit
/// and leaves it a zombie, which keeps the group joinable, and [`finish`]
/// reaps it once no stage of the pipeline can launch any more.
///
/// [`finish`]: Self::finish
pub struct PipelineJobContext {
    /// The group's leader, once one has launched.
    pub launch: Mutex<Option<i32>>,
    pub job_id: AtomicUsize,
    pub pids: Mutex<Vec<i32>>,
    shell_pgid: i32,
    owns_terminal: bool,
    finished: AtomicBool,
}

impl PipelineJobContext {
    pub fn new(shell_pgid: i32, owns_terminal: bool) -> Self {
        Self {
            launch: Mutex::new(None),
            job_id: AtomicUsize::new(0),
            pids: Mutex::new(Vec::new()),
            shell_pgid,
            owns_terminal,
            finished: AtomicBool::new(false),
        }
    }

    /// Whether `pid` leads this pipeline's process group.
    pub fn is_leader(&self, pid: i32) -> bool {
        *self.launch.lock() == Some(pid)
    }

    /// Called by the executor once every stage has completed.
    pub fn finish(&self, env: &crate::Env) {
        if self.owns_terminal
            && let Some(job_id) = env.foreground_job()
        {
            let _ = env.clear_foreground(job_id);
        }
        self.release();
    }

    /// Give the terminal back to the shell and reap the group's leader if it
    /// has ended; a leader still alive (a stopped job) is reaped by whoever
    /// waits for the job.
    fn release(&self) {
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.owns_terminal {
            // SAFETY: ignore SIGTTOU while returning the controlling terminal
            // to the shell process group after the pipeline has joined.
            unsafe {
                libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                libc::tcsetpgrp(libc::STDIN_FILENO, self.shell_pgid);
                libc::signal(libc::SIGTTOU, libc::SIG_DFL);
            }
        }
        if let Some(leader) = *self.launch.lock() {
            crate::jobs::reap_ended(leader);
        }
    }
}

impl Drop for PipelineJobContext {
    fn drop(&mut self) {
        self.release();
    }
}

/// Job management, foreground process tracking, and signal flags.
/// Why a pipeline task asked the statement driver to leave the shell.
///
/// Most requests carry the status directly (`exit 3`). A stage that finishes a
/// command on behalf of the shell, such as `exec cmd`, only learns the status
/// after the pipeline finalizer has collected it, so it asks for the finalized
/// status instead of guessing from the environment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitRequest {
    /// Leave with this status.
    Code(i32),
    /// Leave with the status the pipeline finalizer assigns to this statement.
    StageStatus,
}

#[derive(Default)]
pub struct JobControl {
    pub jobs: Arc<RwLock<JobTable>>,
    /// Woken whenever the job table changes, for `wait`.
    pub job_events: Arc<tokio::sync::Notify>,
    pub fg_mutex: Arc<Mutex<Option<usize>>>,
    pub fg_cvar: Arc<Condvar>,
    pub sigint_pending: Arc<AtomicBool>,
    pub cancellation: Arc<AtomicBool>,
    pub cancellation_notify: Arc<tokio::sync::Notify>,
    /// Set by `exit` executed inside a pipeline task (e.g. a user function,
    /// which runs in a spawned task and cannot return `Flow::Exit` directly).
    /// The statement driver observes it after the pipeline completes and turns
    /// it into `Flow::Exit`.
    pub exit_request: Arc<Mutex<Option<ExitRequest>>>,
}

impl std::fmt::Debug for JobControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobControl")
            .field("jobs", &self.jobs)
            .field("fg_mutex", &self.fg_mutex)
            .field("fg_cvar", &self.fg_cvar)
            .finish()
    }
}

impl Clone for JobControl {
    fn clone(&self) -> Self {
        Self {
            jobs: self.jobs.clone(),
            job_events: self.job_events.clone(),
            fg_mutex: self.fg_mutex.clone(),
            fg_cvar: self.fg_cvar.clone(),
            sigint_pending: self.sigint_pending.clone(),
            cancellation: self.cancellation.clone(),
            cancellation_notify: self.cancellation_notify.clone(),
            exit_request: self.exit_request.clone(),
        }
    }
}
