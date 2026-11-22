// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The shell's jobs: what each one runs, the state of every process in it,
//! and the statuses of finished background jobs that `wait` has yet to
//! collect.
//!
//! A job's processes are watched by exactly one waiter at a time. A
//! foreground stage waits for its own process until the process stops or
//! exits; once the whole job has stopped, a watcher takes it over for the
//! rest of its life. A background job is watched from launch. Resuming,
//! signalling or disowning a job therefore never starts a second waiter.

use crate::Env;
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

/// How many finished background jobs keep their status for `wait`; POSIX
/// lets a shell forget the oldest beyond `CHILD_MAX`.
const REMEMBERED_STATUSES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessState {
    Running,
    Stopped {
        signal: i32,
    },
    /// `status` is the exit status, or 128 plus the terminating signal.
    Exited {
        status: i32,
    },
}

#[derive(Clone, Debug)]
pub struct Process {
    pub pid: i32,
    /// The pipeline's last stage, whose status is the job's.
    pub last_stage: bool,
    pub state: ProcessState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Running,
    /// Every process that has not exited is stopped.
    Stopped,
}

/// Whether the shell waits for the job before reading the next command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Foreground,
    Background,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: usize,
    /// The process group of the job's processes. `None` for a statement
    /// running on a task inside the shell, which has no process to signal.
    pub pgid: Option<i32>,
    pub command: String,
    /// In launch order.
    pub processes: Vec<Process>,
    pub disposition: Disposition,
    pub disowned: bool,
    pub started_at: Instant,
    /// The most recent exit, the job's status when its last stage is not
    /// one of its processes.
    last_exit: Option<i32>,
}

impl Job {
    fn new(id: usize, pgid: Option<i32>, command: &str, disposition: Disposition) -> Self {
        Self {
            id,
            pgid,
            command: command.to_string(),
            processes: Vec::new(),
            disposition,
            disowned: false,
            started_at: Instant::now(),
            last_exit: None,
        }
    }

    pub fn state(&self) -> JobState {
        let mut stopped = false;
        for process in &self.processes {
            match process.state {
                ProcessState::Running => return JobState::Running,
                ProcessState::Stopped { .. } => stopped = true,
                ProcessState::Exited { .. } => {}
            }
        }
        if stopped {
            JobState::Stopped
        } else {
            JobState::Running
        }
    }

    /// The last stage's status once it has exited, otherwise the latest exit.
    pub fn status(&self) -> i32 {
        self.processes
            .iter()
            .find_map(|process| match process.state {
                ProcessState::Exited { status } if process.last_stage => Some(status),
                _ => None,
            })
            .or(self.last_exit)
            .unwrap_or(0)
    }

    pub fn pids(&self) -> impl Iterator<Item = i32> + '_ {
        self.processes.iter().map(|process| process.pid)
    }

    /// The signal that stopped the job, while it is stopped.
    pub fn stop_signal(&self) -> Option<i32> {
        if self.state() != JobState::Stopped {
            return None;
        }
        self.processes
            .iter()
            .find_map(|process| match process.state {
                ProcessState::Stopped { signal } => Some(signal),
                _ => None,
            })
    }

    fn is_finished(&self) -> bool {
        !self.processes.is_empty()
            && self
                .processes
                .iter()
                .all(|process| matches!(process.state, ProcessState::Exited { .. }))
    }
}

/// A finished job whose status `wait` or `fg` has not collected.
#[derive(Clone, Debug)]
struct FinishedJob {
    id: usize,
    pids: Vec<i32>,
    status: i32,
}

/// What a recorded event did to its job.
#[derive(Clone, Debug)]
pub enum Change {
    /// The job was running and has now stopped as a whole.
    Stopped(Job),
    /// The job has finished and left the table.
    Finished { job: Job, status: i32 },
}

/// The process of an external command joining a job.
pub struct Launch<'a> {
    pub pgid: i32,
    pub pid: i32,
    /// Appended to the job's command line, `|`-separated.
    pub command: &'a str,
    pub last_stage: bool,
    /// The id the job takes if this process starts it.
    pub id: Option<usize>,
    pub disposition: Disposition,
}

/// A `wait` operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitTarget {
    Pid(i32),
    Job(usize),
}

impl WaitTarget {
    /// A pid, or `%N` for job `N`.
    pub fn parse(operand: &str) -> Option<Self> {
        match operand.strip_prefix('%') {
            Some(id) => id.parse().ok().map(Self::Job),
            None => operand.parse().ok().map(Self::Pid),
        }
    }
}

enum Collected {
    Finished(i32),
    Pending,
    Unknown,
}

#[derive(Debug, Default)]
pub struct JobTable {
    live: BTreeMap<usize, Job>,
    finished: VecDeque<FinishedJob>,
}

impl JobTable {
    /// Live jobs, by id.
    pub fn jobs(&self) -> impl Iterator<Item = &Job> {
        self.live.values()
    }

    pub fn get(&self, id: usize) -> Option<&Job> {
        self.live.get(&id)
    }

    pub fn job_of_pid(&self, pid: i32) -> Option<&Job> {
        self.live.values().find(|job| job.pids().any(|p| p == pid))
    }

    pub fn process_state(&self, pid: i32) -> Option<ProcessState> {
        self.live
            .values()
            .flat_map(|job| &job.processes)
            .find(|process| process.pid == pid)
            .map(|process| process.state)
    }

    /// The job `fg`, `bg` and `disown` act on without an operand: the newest
    /// one with processes to signal.
    pub fn current(&self) -> Option<&Job> {
        self.live
            .values()
            .rev()
            .find(|job| !job.disowned && job.pgid.is_some())
    }

    /// Jobs the user still owns.
    pub fn count(&self) -> usize {
        self.live.values().filter(|job| !job.disowned).count()
    }

    pub fn has_background(&self) -> bool {
        self.live
            .values()
            .any(|job| job.disposition == Disposition::Background)
    }

    fn next_id(&self) -> usize {
        self.live.keys().next_back().map_or(1, |id| id + 1)
    }

    /// Add `launch`'s process to the job of its process group, starting the
    /// job if it has none. Returns the job's id.
    pub fn add_process(&mut self, launch: Launch<'_>) -> usize {
        let id = match self.live.values().find(|job| job.pgid == Some(launch.pgid)) {
            Some(job) => job.id,
            None => {
                let id = launch
                    .id
                    .filter(|id| !self.live.contains_key(id))
                    .unwrap_or_else(|| self.next_id());
                self.live
                    .insert(id, Job::new(id, Some(launch.pgid), "", launch.disposition));
                id
            }
        };
        let Some(job) = self.live.get_mut(&id) else {
            return id;
        };
        if job.pids().all(|pid| pid != launch.pid) {
            if !job.command.is_empty() {
                job.command.push_str(" | ");
            }
            job.command.push_str(launch.command);
            job.processes.push(Process {
                pid: launch.pid,
                last_stage: launch.last_stage,
                state: ProcessState::Running,
            });
        }
        id
    }

    /// Start a background job for a statement running inside the shell.
    pub fn add_task(&mut self, command: &str) -> usize {
        let id = self.next_id();
        self.live
            .insert(id, Job::new(id, None, command, Disposition::Background));
        id
    }

    /// Record what became of process `pid`.
    pub fn record(&mut self, pid: i32, state: ProcessState) -> Option<Change> {
        let job = self
            .live
            .values_mut()
            .find(|job| job.pids().any(|p| p == pid))?;
        let before = job.state();
        let process = job
            .processes
            .iter_mut()
            .find(|process| process.pid == pid)?;
        process.state = state;
        if let ProcessState::Exited { status } = state {
            job.last_exit = Some(status);
        }
        if job.is_finished() {
            let id = job.id;
            return self.finish(id, None);
        }
        if before == JobState::Running && job.state() == JobState::Stopped {
            // The shell no longer waits for a stopped job.
            job.disposition = Disposition::Background;
            return Some(Change::Stopped(job.clone()));
        }
        None
    }

    /// Finish a job whose processes can no longer be waited for, with the
    /// statuses seen so far.
    pub fn abandon(&mut self, id: usize) -> Option<Change> {
        self.finish(id, None)
    }

    /// Finish a statement running inside the shell with `status`.
    pub fn finish_task(&mut self, id: usize, status: i32) -> Option<Change> {
        self.finish(id, Some(status))
    }

    fn finish(&mut self, id: usize, status: Option<i32>) -> Option<Change> {
        let job = self.live.remove(&id)?;
        let status = status.unwrap_or_else(|| job.status());
        if job.disposition == Disposition::Background && !job.disowned {
            self.remember(&job, status);
        }
        Some(Change::Finished { job, status })
    }

    fn remember(&mut self, job: &Job, status: i32) {
        if self.finished.len() == REMEMBERED_STATUSES {
            self.finished.pop_front();
        }
        self.finished.push_back(FinishedJob {
            id: job.id,
            pids: job.pids().collect(),
            status,
        });
    }

    /// Drop a foreground job its launcher has reaped itself.
    pub fn forget(&mut self, id: usize) {
        self.live.remove(&id);
    }

    /// Mark a stopped job's processes running again, in the foreground or the
    /// background. Returns the job as resumed.
    pub fn resume(&mut self, id: usize, disposition: Disposition) -> Option<Job> {
        let job = self.live.get_mut(&id)?;
        for process in &mut job.processes {
            if let ProcessState::Stopped { .. } = process.state {
                process.state = ProcessState::Running;
            }
        }
        job.disposition = disposition;
        Some(job.clone())
    }

    pub fn disown(&mut self, id: usize) -> bool {
        self.live
            .get_mut(&id)
            .map(|job| job.disowned = true)
            .is_some()
    }

    fn collect(&mut self, target: WaitTarget) -> Collected {
        let live = match target {
            WaitTarget::Job(id) => self.live.get(&id),
            WaitTarget::Pid(pid) => self.job_of_pid(pid),
        };
        if live.is_some_and(|job| !job.disowned) {
            return Collected::Pending;
        }
        let finished = self.finished.iter().rposition(|finished| match target {
            WaitTarget::Job(id) => finished.id == id,
            WaitTarget::Pid(pid) => finished.pids.contains(&pid),
        });
        match finished.and_then(|index| self.finished.remove(index)) {
            Some(finished) => Collected::Finished(finished.status),
            None => Collected::Unknown,
        }
    }

    fn has_running_background(&self) -> bool {
        self.live.values().any(|job| {
            !job.disowned
                && job.disposition == Disposition::Background
                && job.state() == JobState::Running
        })
    }
}

impl crate::job_control::JobControl {
    fn apply<T>(&self, update: impl FnOnce(&mut JobTable) -> T) -> T {
        let result = update(&mut *lock_jobs!(self.jobs.write()));
        self.job_events.notify_waiters();
        result
    }

    pub fn add_process(&self, launch: Launch<'_>) -> usize {
        self.apply(|jobs| jobs.add_process(launch))
    }

    pub fn add_task(&self, command: &str) -> usize {
        self.apply(|jobs| jobs.add_task(command))
    }

    pub fn record(&self, pid: i32, state: ProcessState) -> Option<Change> {
        self.apply(|jobs| jobs.record(pid, state))
    }

    pub fn finish_task(&self, id: usize, status: i32) -> Option<Change> {
        self.apply(|jobs| jobs.finish_task(id, status))
    }

    pub fn forget(&self, id: usize) {
        self.apply(|jobs| jobs.forget(id));
    }

    pub fn resume(&self, id: usize, disposition: Disposition) -> Option<Job> {
        self.apply(|jobs| jobs.resume(id, disposition))
    }

    pub fn disown(&self, id: usize) -> bool {
        self.apply(|jobs| jobs.disown(id))
    }

    /// How job `id` left the foreground after `fg` resumed it: 128 plus the
    /// signal that stopped it again, or its status once it has finished.
    pub fn take_foreground_status(&self, id: usize) -> Option<i32> {
        let mut jobs = lock_jobs!(self.jobs.write());
        if let Some(job) = jobs.get(id) {
            return job.stop_signal().map(|signal| 128 + signal);
        }
        match jobs.collect(WaitTarget::Job(id)) {
            Collected::Finished(status) => Some(status),
            Collected::Pending | Collected::Unknown => None,
        }
    }

    /// Wait until `target` finishes and take its status, or `None` when it is
    /// not a job of this shell.
    pub async fn wait_for(&self, target: WaitTarget) -> Option<i32> {
        loop {
            // Subscribe before looking, so a change in between still wakes us.
            let changed = self.job_events.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            match lock_jobs!(self.jobs.write()).collect(target) {
                Collected::Finished(status) => return Some(status),
                Collected::Unknown => return None,
                Collected::Pending => {}
            }
            changed.await;
        }
    }

    /// Wait until no background job is running, then forget the statuses of
    /// those that finished (POSIX `wait` without operands).
    pub async fn wait_for_all(&self) {
        loop {
            let changed = self.job_events.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut jobs = lock_jobs!(self.jobs.write());
                if !jobs.has_running_background() {
                    jobs.finished.clear();
                    return;
                }
            }
            changed.await;
        }
    }
}

/// Decode a `waitpid` status, `None` for a status this shell does not track.
fn decode(status: i32) -> Option<ProcessState> {
    if libc::WIFSTOPPED(status) {
        Some(ProcessState::Stopped {
            signal: libc::WSTOPSIG(status),
        })
    } else if libc::WIFCONTINUED(status) {
        Some(ProcessState::Running)
    } else if libc::WIFEXITED(status) {
        Some(ProcessState::Exited {
            status: libc::WEXITSTATUS(status),
        })
    } else if libc::WIFSIGNALED(status) {
        Some(ProcessState::Exited {
            status: 128 + libc::WTERMSIG(status),
        })
    } else {
        None
    }
}

/// The next change of a child matching `target` (a pid, or minus a process
/// group), retrying interrupted waits.
fn wait_child(target: i32, flags: libc::c_int) -> std::io::Result<(i32, ProcessState)> {
    loop {
        let mut status = 0;
        // SAFETY: waits only for this shell's own children selected by
        // `target`, writing the status to a valid stack slot.
        let pid = unsafe { libc::waitpid(target, &mut status, flags) };
        if pid < 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(error);
        }
        if let Some(state) = decode(status) {
            return Ok((pid, state));
        }
    }
}

/// Whether a waited-for process is reaped as soon as it ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retain {
    No,
    /// The pipeline's group leader: left unreaped until the pipeline finishes.
    GroupLeader,
}

/// `siginfo_t::si_code` values for a child's state change. libc defines them
/// for Linux only; macOS uses the same numbers.
const CLD_EXITED: libc::c_int = 1;
const CLD_KILLED: libc::c_int = 2;
const CLD_DUMPED: libc::c_int = 3;
#[cfg(target_os = "linux")]
const _: () = assert!(
    CLD_EXITED == libc::CLD_EXITED
        && CLD_KILLED == libc::CLD_KILLED
        && CLD_DUMPED == libc::CLD_DUMPED
);

/// The next change of `pid`, leaving it unreaped when it has ended.
///
/// The zombie keeps the group it leads joinable until [`reap_ended`]. Stops
/// are consumed with `WSTOPPED` alone, so a racing exit is never reaped here.
fn wait_child_retaining(pid: i32) -> std::io::Result<ProcessState> {
    let wait = |flags| -> std::io::Result<libc::siginfo_t> {
        loop {
            // SAFETY: an all-zero `siginfo_t` is a valid value to be written.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: waits only for this shell's own child `pid`, writing to
            // a valid `siginfo_t`.
            let result = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags) };
            if result == 0 {
                return Ok(info);
            }
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EINTR) {
                return Err(error);
            }
        }
    };
    loop {
        let info = wait(libc::WEXITED | libc::WSTOPPED | libc::WNOWAIT)?;
        // SAFETY: `waitid` filled `info` for a child state change.
        let status = unsafe { info.si_status() };
        match info.si_code {
            CLD_EXITED => return Ok(ProcessState::Exited { status }),
            CLD_KILLED | CLD_DUMPED => {
                return Ok(ProcessState::Exited {
                    status: 128 + status,
                });
            }
            _ => {
                // SAFETY: as above; `si_pid` is zero when no stop was pending.
                let consumed = wait(libc::WSTOPPED | libc::WNOHANG)?;
                if unsafe { consumed.si_pid() } != 0 {
                    // SAFETY: `waitid` filled `consumed` for this stop.
                    let signal = unsafe { consumed.si_status() };
                    return Ok(ProcessState::Stopped { signal });
                }
            }
        }
    }
}

/// Reap `pid` if it has ended, without waiting for it.
pub(crate) fn reap_ended(pid: i32) {
    let mut status = 0;
    // SAFETY: a non-blocking wait for this shell's own child `pid`.
    unsafe {
        libc::waitpid(pid, &mut status, libc::WNOHANG);
    }
}

fn reclaim_terminal() {
    // SAFETY: SIGTTOU is ignored while the shell takes its own process group
    // back as the terminal's foreground group.
    unsafe {
        libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        libc::tcsetpgrp(libc::STDIN_FILENO, libc::getpgrp());
        libc::signal(libc::SIGTTOU, libc::SIG_DFL);
    }
}

fn announce_stop(job: &Job) {
    if !job.disowned {
        println!("\n[{}] + Suspended {}", job.id, job.command);
    }
}

/// Tell the user a background job has finished when `notify` asks for it.
pub(crate) fn announce_finish(env: &Env, job: &Job, status: i32) {
    if job.disowned || job.disposition != Disposition::Background {
        return;
    }
    let (notify, threshold) = {
        let options = env.options.read();
        (options.notify, options.notify_threshold)
    };
    if notify && job.started_at.elapsed().as_secs() >= threshold {
        let outcome = if status == 0 {
            "Done".to_string()
        } else {
            format!("Exit {status}")
        };
        eprintln!("[{}]\t{outcome}\t{}", job.id, job.command);
    }
}

/// Watch job `id`'s process group until the job finishes. A foreground job
/// that stops or finishes here gives the terminal back and releases `fg`;
/// `on_finish` runs once the job has left the table.
pub(crate) fn watch(env: Env, id: usize, pgid: i32, on_finish: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name(format!("job-{id}"))
        .spawn(move || {
            loop {
                let change = match wait_child(-pgid, libc::WUNTRACED | libc::WCONTINUED) {
                    Ok((pid, state)) => env.job_control.record(pid, state),
                    // Nothing left in the group to wait for.
                    Err(_) => env.job_control.apply(|jobs| jobs.abandon(id)),
                };
                let in_foreground = env.foreground_job() == Some(id);
                match change {
                    Some(Change::Stopped(job)) => {
                        if in_foreground {
                            announce_stop(&job);
                            reclaim_terminal();
                            let _ = env.clear_foreground(id);
                        }
                    }
                    Some(Change::Finished { job, status }) => {
                        if in_foreground {
                            // For `fg`, which takes it once the job leaves the foreground.
                            env.job_control.apply(|jobs| jobs.remember(&job, status));
                            reclaim_terminal();
                            let _ = env.clear_foreground(id);
                        }
                        announce_finish(&env, &job, status);
                        on_finish();
                        return;
                    }
                    None => {
                        if lock_jobs!(env.job_control.jobs.read()).get(id).is_none() {
                            return;
                        }
                    }
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("fsh: cannot watch job {id}: {error}");
    }
}

/// Announce job `id` and hand it to a watcher if it is stopped.
pub(crate) fn hand_over_if_stopped(env: &Env, id: usize) {
    let stopped = lock_jobs!(env.job_control.jobs.read())
        .get(id)
        .filter(|job| job.state() == JobState::Stopped)
        .cloned();
    if let Some(job) = stopped {
        announce_stop(&job);
        if let Some(pgid) = job.pgid {
            watch(env.clone(), job.id, pgid, || {});
        }
    }
}

/// Wait for one foreground process until it stops or exits, and return its
/// status: the exit status, or 128 plus the stopping or terminating signal.
/// A stop that leaves the whole job stopped hands the job to a watcher.
/// `clear_foreground` is false for a pipeline stage, whose executor releases
/// the foreground and judges a stop once every stage has joined: until then
/// the job may not hold every stage, and a watcher started early would take
/// the stop of a stage that joins later from that stage's own waiter.
pub(crate) fn wait_foreground_process(
    env: &Env,
    pid: i32,
    job_id: usize,
    restore_terminal: bool,
    clear_foreground: bool,
    retain: Retain,
) -> i32 {
    let outcome = match retain {
        Retain::No => wait_child(pid, libc::WUNTRACED),
        Retain::GroupLeader => wait_child_retaining(pid).map(|state| (pid, state)),
    };
    if restore_terminal {
        reclaim_terminal();
    }
    let release = || {
        if clear_foreground {
            let _ = env.clear_foreground(job_id);
        }
    };
    let state = match outcome {
        Ok((_, state)) => state,
        // Another waiter reaped it: its status is not observable here.
        Err(error) if error.raw_os_error() == Some(libc::ECHILD) => {
            let status = env.recorded_stage_status().unwrap_or(0) as i32;
            env.job_control.record(pid, ProcessState::Exited { status });
            release();
            return status;
        }
        Err(_) => ProcessState::Exited { status: 1 },
    };
    let change = env.job_control.record(pid, state);
    release();
    let status = match state {
        ProcessState::Stopped { signal } => {
            if clear_foreground && let Some(Change::Stopped(job)) = change {
                announce_stop(&job);
                if let Some(pgid) = job.pgid {
                    watch(env.clone(), job.id, pgid, || {});
                }
            }
            128 + signal
        }
        ProcessState::Exited { status } => status,
        ProcessState::Running => 0,
    };
    // The stage records its own status; `pipefail` arbitration belongs to the
    // finalizer, which can see every stage instead of the last writer.
    env.record_stage_status(i64::from(status));
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(pgid: i32, pid: i32, command: &str, last_stage: bool) -> Launch<'_> {
        Launch {
            pgid,
            pid,
            command,
            last_stage,
            id: None,
            disposition: Disposition::Foreground,
        }
    }

    fn pipeline(jobs: &mut JobTable) -> usize {
        jobs.add_process(launch(10, 10, "make", false));
        jobs.add_process(launch(10, 11, "tee log", true))
    }

    #[test]
    fn the_processes_of_a_process_group_form_one_job() {
        let mut jobs = JobTable::default();
        let id = pipeline(&mut jobs);
        jobs.add_process(launch(20, 20, "sleep 9", true));
        assert_eq!(jobs.count(), 2);
        let job = jobs.get(id).expect("pipeline job");
        assert_eq!(job.command, "make | tee log");
        assert_eq!(job.pids().collect::<Vec<_>>(), [10, 11]);
        assert_eq!(
            jobs.jobs().map(|job| job.id).collect::<Vec<_>>(),
            [1, 2],
            "listed by id"
        );
    }

    #[test]
    fn a_job_stops_once_every_live_process_has_stopped() {
        let mut jobs = JobTable::default();
        let id = pipeline(&mut jobs);
        let stop = ProcessState::Stopped { signal: 20 };
        assert!(jobs.record(10, stop).is_none());
        assert_eq!(jobs.get(id).map(Job::state), Some(JobState::Running));
        assert!(matches!(jobs.record(11, stop), Some(Change::Stopped(_))));
        let job = jobs.get(id).expect("stopped job");
        assert_eq!(job.state(), JobState::Stopped);
        assert_eq!(job.disposition, Disposition::Background);
        assert!(jobs.record(10, stop).is_none(), "reported once");
    }

    #[test]
    fn a_finished_job_reports_its_last_stage_and_leaves_the_table() {
        let mut jobs = JobTable::default();
        let id = pipeline(&mut jobs);
        jobs.resume(id, Disposition::Background);
        assert!(
            jobs.record(11, ProcessState::Exited { status: 3 })
                .is_none()
        );
        assert!(
            matches!(
                jobs.record(10, ProcessState::Exited { status: 0 }),
                Some(Change::Finished { status: 3, .. })
            ),
            "the job finishes with its last stage's status"
        );
        assert!(jobs.get(id).is_none());
        assert!(matches!(
            jobs.collect(WaitTarget::Job(id)),
            Collected::Finished(3)
        ));
        assert!(matches!(
            jobs.collect(WaitTarget::Job(id)),
            Collected::Unknown
        ));
    }

    #[test]
    fn wait_finds_a_background_job_by_any_of_its_processes() {
        let mut jobs = JobTable::default();
        let id = pipeline(&mut jobs);
        jobs.resume(id, Disposition::Background);
        assert!(matches!(
            jobs.collect(WaitTarget::Pid(10)),
            Collected::Pending
        ));
        jobs.record(10, ProcessState::Exited { status: 0 });
        jobs.record(11, ProcessState::Exited { status: 4 });
        assert!(matches!(
            jobs.collect(WaitTarget::Pid(10)),
            Collected::Finished(4)
        ));
    }

    #[test]
    fn foreground_and_disowned_jobs_leave_no_status_to_wait_for() {
        let mut jobs = JobTable::default();
        let foreground = jobs.add_process(launch(10, 10, "ls", true));
        jobs.record(10, ProcessState::Exited { status: 0 });
        assert!(matches!(
            jobs.collect(WaitTarget::Job(foreground)),
            Collected::Unknown
        ));

        let task = jobs.add_task("sleep 1");
        assert!(jobs.disown(task));
        assert!(!jobs.has_running_background());
        jobs.finish_task(task, 0);
        assert!(matches!(
            jobs.collect(WaitTarget::Job(task)),
            Collected::Unknown
        ));
    }

    #[test]
    fn wait_targets_parse_pids_and_job_ids() {
        assert_eq!(WaitTarget::parse("%2"), Some(WaitTarget::Job(2)));
        assert_eq!(WaitTarget::parse("123"), Some(WaitTarget::Pid(123)));
        assert_eq!(WaitTarget::parse("%x"), None);
    }
}
