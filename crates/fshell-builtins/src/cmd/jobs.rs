// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::error::BuiltinError;
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, OptionSyntax, Positional, Signature, ValueKind,
};
use fshell_engine::jobs::{Disposition, JobState, WaitTarget};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;

pub static JOBS: CommandSpec = CommandSpec {
    name: "jobs",
    aliases: &[],
    summary: "List background and suspended jobs",
    description: "Prints each job this shell started and has not disowned: its \
        number, whether it is running or suspended, and its command.",
    signature: Signature::NONE,
    examples: &[Example {
        input: "sleep 60 &; jobs",
        explanation: "The sleep, running as job 1.",
    }],
    related: &["fg", "bg", "disown", "wait"],
    contract: Contract::NONE,
};

pub fn jobs_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let lines: Vec<String> = env
        .job_control
        .jobs
        .read()
        .jobs()
        .filter(|job| !job.disowned)
        .map(|job| {
            let state = match job.state() {
                JobState::Running => "Running",
                JobState::Stopped => "Suspended",
            };
            format!("[{:>3}] {:<10} {}", job.id, state, job.command)
        })
        .collect();
    tokio::spawn(async move {
        for line in lines {
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::String(line))))
                .await;
        }
    });
    Ok(())
}

/// A job number, written `N` or `%N`.
fn job_number(val: &Val) -> Option<Val> {
    match val {
        Val::Int(n) if *n >= 0 => Some(val.clone()),
        Val::String(text) => text
            .strip_prefix('%')
            .unwrap_or(text)
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0)
            .map(Val::Int),
        _ => None,
    }
}

const JOB: Positional = Positional {
    name: "JOB",
    kind: ValueKind::Custom {
        expected: "a job number such as 1 or %1",
        convert: job_number,
    },
    description: "",
    required: false,
};

const fn job_command(
    name: &'static str,
    summary: &'static str,
    description: &'static str,
    example: &'static [Example],
) -> CommandSpec {
    CommandSpec {
        name,
        aliases: &[],
        summary,
        description,
        signature: Signature {
            positionals: &[JOB],
            ..Signature::NONE
        },
        examples: example,
        related: &["jobs"],
        contract: Contract::NONE,
    }
}

pub static FG: CommandSpec = job_command(
    "fg",
    "Bring a job to the foreground",
    "Resumes JOB, the current job by default, in the foreground and gives it \
        the terminal until it exits or is suspended again.",
    &[Example {
        input: "fg %1",
        explanation: "Continue job 1 in the foreground.",
    }],
);

pub static BG: CommandSpec = job_command(
    "bg",
    "Resume a suspended job in the background",
    "Resumes JOB, the current job by default, in the background.",
    &[Example {
        input: "bg",
        explanation: "Continue the job just suspended with Ctrl-Z.",
    }],
);

pub static DISOWN: CommandSpec = job_command(
    "disown",
    "Forget a job",
    "Removes JOB, the current job by default, from the job table, so the \
        shell neither lists it nor waits for it, and it keeps running when the \
        shell exits.",
    &[Example {
        input: "disown %2",
        explanation: "Let job 2 outlive the shell.",
    }],
);

fn resolve_job(args: &Arguments, env: &Env, cmd: &str) -> Result<(usize, i32, String), Diagnostic> {
    let job_id = if let Some(Val::Int(n)) = args.operand("JOB") {
        usize::try_from(*n).unwrap_or(usize::MAX)
    } else {
        env.job_control
            .jobs
            .read()
            .current()
            .map(|job| job.id)
            .ok_or_else(|| format!("{cmd}: no current job"))?
    };

    let jobs = env.job_control.jobs.read();
    jobs.get(job_id)
        .filter(|job| !job.disowned)
        .and_then(|job| Some((job_id, job.pgid?, job.command.clone())))
        .ok_or_else(|| format!("{cmd}: job {job_id} not found").into())
}

pub fn fg_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    _tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let (job_id, pgid, cmd) = resolve_job(&args, env, "fg")?;

    println!("Resuming foreground: {}", cmd);

    let restore_terminal =
        !fshell_engine::is_test_mode() && unsafe { libc::isatty(libc::STDIN_FILENO) == 1 };

    struct FgTerminalGuard {
        restore_terminal: bool,
        raw_mode_was_enabled: bool,
        shell_pgid: i32,
    }

    impl FgTerminalGuard {
        fn new(restore_terminal: bool) -> Self {
            let mut raw_mode_was_enabled = false;
            if restore_terminal {
                raw_mode_was_enabled = fshell_terminal::is_raw_mode_enabled();
                if raw_mode_was_enabled {
                    let _ = fshell_terminal::disable_raw_mode();
                }
            }
            #[cfg(unix)]
            let shell_pgid = unsafe { libc::getpgrp() };
            #[cfg(not(unix))]
            let shell_pgid = 0;

            Self {
                restore_terminal,
                raw_mode_was_enabled,
                shell_pgid,
            }
        }
    }

    impl Drop for FgTerminalGuard {
        fn drop(&mut self) {
            if self.restore_terminal {
                #[cfg(unix)]
                unsafe {
                    // SAFETY: Restoring the shell to the foreground process group requires
                    // disabling SIGTTOU to prevent the shell process itself from being stopped
                    // when we call tcsetpgrp. This is a standard job-control pattern.
                    // While signal handlers are global per-process and calling libc::signal in
                    // a multi-threaded executor has potential race conditions (e.g., if other threads
                    // expect SIGTTOU default behavior at the same moment), this shell isolates
                    // terminal stdout/stderr interaction of all background pipelines.
                    // The main task execution thread is the sole controller of the terminal's
                    // active foreground process group.
                    libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                    libc::tcsetpgrp(libc::STDIN_FILENO, self.shell_pgid);
                    libc::signal(libc::SIGTTOU, libc::SIG_DFL);
                }
                if self.raw_mode_was_enabled {
                    let _ = fshell_terminal::enable_raw_mode();
                }
            }
        }
    }

    let _guard = FgTerminalGuard::new(restore_terminal);

    // The job's watcher releases the foreground when it stops or finishes, so
    // the job must be marked running and in the foreground before it resumes.
    env.job_control.resume(job_id, Disposition::Foreground);
    env.set_foreground_job(Some(job_id))
        .map_err(|e| e.to_string())?;

    if restore_terminal {
        unsafe {
            libc::signal(libc::SIGTTOU, libc::SIG_IGN);
            libc::tcsetpgrp(libc::STDIN_FILENO, pgid);
            libc::signal(libc::SIGTTOU, libc::SIG_DFL);
        }
    }

    unsafe {
        libc::kill(-pgid, libc::SIGCONT);
    }

    env.wait_foreground(job_id)?;
    if let Some(status) = env.job_control.take_foreground_status(job_id) {
        env.report_stage_error_code(i64::from(status));
    }

    Ok(())
}

pub fn bg_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    _tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let (job_id, pgid, cmd) = resolve_job(&args, env, "bg")?;

    println!("[{}] + Resuming background {}", job_id, cmd);
    env.job_control.resume(job_id, Disposition::Background);
    unsafe {
        libc::kill(-pgid, libc::SIGCONT);
    }
    Ok(())
}

/// Maps a POSIX signal specification (a name such as `TERM`/`SIGKILL` or a
/// number such as `9`) to a signal number. Leading `SIG` is optional and the
/// name is case-insensitive.
fn parse_signal_spec(spec: &str) -> Option<libc::c_int> {
    if let Ok(number) = spec.parse::<libc::c_int>() {
        return Some(number.abs());
    }
    let upper = spec.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    let signal = match name {
        "HUP" => libc::SIGHUP,
        "INT" => libc::SIGINT,
        "QUIT" => libc::SIGQUIT,
        "ILL" => libc::SIGILL,
        "TRAP" => libc::SIGTRAP,
        "ABRT" | "IOT" => libc::SIGABRT,
        "BUS" => libc::SIGBUS,
        "FPE" => libc::SIGFPE,
        "KILL" => libc::SIGKILL,
        "USR1" => libc::SIGUSR1,
        "SEGV" => libc::SIGSEGV,
        "USR2" => libc::SIGUSR2,
        "PIPE" => libc::SIGPIPE,
        "ALRM" => libc::SIGALRM,
        "TERM" => libc::SIGTERM,
        "CHLD" | "CLD" => libc::SIGCHLD,
        "CONT" => libc::SIGCONT,
        "STOP" => libc::SIGSTOP,
        "TSTP" => libc::SIGTSTP,
        "TTIN" => libc::SIGTTIN,
        "TTOU" => libc::SIGTTOU,
        "URG" => libc::SIGURG,
        "XCPU" => libc::SIGXCPU,
        "XFSZ" => libc::SIGXFSZ,
        "VTALRM" => libc::SIGVTALRM,
        "PROF" => libc::SIGPROF,
        "WINCH" => libc::SIGWINCH,
        "IO" | "POLL" => libc::SIGIO,
        "SYS" => libc::SIGSYS,
        _ => return None,
    };
    Some(signal)
}

/// Names printed by `kill -l`, in the conventional order.
const SIGNAL_NAMES: &[&str] = &[
    "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV", "USR2",
    "PIPE", "ALRM", "TERM", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG", "XCPU", "XFSZ",
    "VTALRM", "PROF", "WINCH", "IO", "SYS",
];

fn invalid_signal(spec: &str, span: Option<Span>) -> Diagnostic {
    BuiltinError::InvalidArgument {
        cmd: "kill".into(),
        arg: format!("invalid signal '{spec}'"),
        span,
    }
    .into()
}

fn signal_process(pid: libc::pid_t, signal: libc::c_int) -> Result<(), String> {
    // SAFETY: `kill` only sends a signal; the result is checked.
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(format!("({pid}) - {}", std::io::Error::last_os_error()))
    }
}

/// Signal a job's process group. A stopped job is continued so a
/// terminating signal can take effect; its watcher records how it ends.
fn signal_job(env: &Env, job_id: usize, signal: libc::c_int) -> Result<(), String> {
    let (pgid, stopped) = env
        .job_control
        .jobs
        .read()
        .get(job_id)
        .filter(|job| !job.disowned)
        .and_then(|job| Some((job.pgid?, job.state() == JobState::Stopped)))
        .ok_or_else(|| format!("%{job_id}: no such job"))?;
    signal_process(-pgid, signal)?;
    let terminating = !matches!(
        signal,
        0 | libc::SIGSTOP | libc::SIGTSTP | libc::SIGTTIN | libc::SIGTTOU | libc::SIGCONT
    );
    if stopped && terminating {
        signal_process(-pgid, libc::SIGCONT)?;
    }
    Ok(())
}

pub static KILL: CommandSpec = CommandSpec {
    name: "kill",
    aliases: &[],
    summary: "Send a signal to processes or jobs",
    description: "Sends SIGTERM, or the signal named before the first target, to each TARGET: a process \\
        id, a negative process group id, or a job as `%N`. The signal is written `-s NAME`, \\
        `-n NUMBER`, `-NAME` or `-NUMBER`, with or without the `SIG` prefix. `kill -l` lists \\
        the signal names, and `kill -l STATUS` names the signal a number or a `128 + n` \\
        exit status stands for.",
    signature: Signature {
        rest: Some(Positional {
            name: "TARGET",
            kind: ValueKind::Any,
            description: "A process id, a negative process group id, or `%N`",
            required: false,
        }),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "kill %1",
            explanation: "End job 1.",
        },
        Example {
            input: "kill -HUP 1234",
            explanation: "Send SIGHUP to process 1234.",
        },
        Example {
            input: "kill -l 137",
            explanation: "Name the signal behind status 137: KILL.",
        },
    ],
    related: &["jobs", "wait", "trap"],
    contract: Contract::NONE,
};

pub fn kill_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let args = args.rest();
    // POSIX: `kill [-s signal | -n number | -signal] pid...`. A signal option
    // is only recognised before the first operand, so `kill -9 -1234` treats
    // `-1234` as a (process-group) target, not another signal.
    let mut signal = libc::SIGTERM;
    let mut list = false;
    let mut targets: Vec<Val> = Vec::new();
    let mut index = 0;
    let mut saw_operand = false;

    while index < args.len() {
        if !saw_operand {
            match &args[index] {
                Val::String(flag) if flag == "-l" => {
                    list = true;
                    index += 1;
                    continue;
                }
                Val::String(flag) if flag == "-s" || flag == "-n" => {
                    let spec = args.get(index + 1).ok_or_else(|| {
                        Diagnostic::from(format!("kill: {flag} requires a signal argument"))
                    })?;
                    let spec = spec.to_text();
                    signal = parse_signal_spec(&spec)
                        .ok_or_else(|| invalid_signal(&spec, span.clone()))?;
                    index += 2;
                    continue;
                }
                Val::String(flag) if flag.starts_with('-') && flag.len() > 1 => {
                    let spec = &flag[1..];
                    signal = parse_signal_spec(spec)
                        .ok_or_else(|| invalid_signal(spec, span.clone()))?;
                    index += 1;
                    continue;
                }
                Val::Int(number) if *number < 0 => {
                    signal = (-*number).clamp(0, libc::c_int::MAX as i64) as libc::c_int;
                    index += 1;
                    continue;
                }
                _ => {}
            }
        }
        targets.push(args[index].clone());
        saw_operand = true;
        index += 1;
    }

    if list {
        // `kill -l status`: the signal a number or a `128 + n` exit status names.
        let mut names = Vec::new();
        for target in &targets {
            let number = target
                .to_text()
                .parse::<libc::c_int>()
                .ok()
                .map(|number| if number > 128 { number - 128 } else { number });
            let name = number
                .and_then(|number| {
                    SIGNAL_NAMES
                        .iter()
                        .find(|name| parse_signal_spec(name) == Some(number))
                })
                .ok_or_else(|| invalid_signal(&target.to_text(), span.clone()))?;
            names.push(*name);
        }
        let line = if names.is_empty() {
            SIGNAL_NAMES.join(" ")
        } else {
            names.join("\n")
        };
        tokio::spawn(async move {
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::String(line))))
                .await;
        });
        return Ok(());
    }

    if targets.is_empty() {
        return Err("kill: expected at least one PID or job ID"
            .to_string()
            .into());
    }

    let mut failures = Vec::new();
    for target in &targets {
        let outcome = match target {
            // A bare (or negative, for a process group) number is a PID.
            Val::Int(pid) => match libc::pid_t::try_from(*pid) {
                Ok(pid) => signal_process(pid, signal),
                Err(_) => Err(format!("{pid}: arguments must be process or job IDs")),
            },
            Val::String(s) => {
                if let Some(job_ref) = s.strip_prefix('%') {
                    let job_id: usize =
                        job_ref.parse().map_err(|_| BuiltinError::InvalidArgument {
                            cmd: "kill".into(),
                            arg: format!("invalid job ID: {s}"),
                            span: span.clone(),
                        })?;
                    signal_job(env, job_id, signal)
                } else if let Ok(pid) = s.parse::<libc::pid_t>() {
                    signal_process(pid, signal)
                } else {
                    return Err(BuiltinError::InvalidArgument {
                        cmd: "kill".into(),
                        arg: format!("invalid PID or job ID: {s}"),
                        span: span.clone(),
                    }
                    .into());
                }
            }
            _ => {
                return Err("kill: argument must be a PID or a %job ID"
                    .to_string()
                    .into());
            }
        };
        if let Err(message) = outcome {
            failures.push(format!("kill: {message}"));
        }
    }
    // Every operand is attempted; any failure fails the command.
    if !failures.is_empty() {
        return Err(failures.join("\n").into());
    }
    Ok(())
}

/// `wait [pid|%job ...]`: wait for every background job, or for the given
/// ones, and leave the last one's exit status (127 for one this shell does
/// not know). It prints nothing.
pub static WAIT: CommandSpec = CommandSpec {
    name: "wait",
    aliases: &[],
    summary: "Wait for background jobs to finish",
    description: "Waits for every background job, or for each TARGET (a process ID \
        or `%N` job), and leaves the last one's exit status: 127 for a target \
        this shell did not start. It prints nothing.",
    signature: Signature {
        rest: Some(Positional {
            name: "TARGET",
            kind: ValueKind::Text,
            description: "",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "build &; test &; wait",
        explanation: "Run build and test side by side, then continue.",
    }],
    related: &["jobs"],
    contract: Contract::NONE,
};

pub fn wait_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let env = env.clone();
    let operands: Vec<String> = args.rest().iter().map(Val::to_text).collect();
    tokio::spawn(async move {
        // Holding the output sender keeps the stage open until waiting ends.
        let _stage_open = tx;
        if operands.is_empty() {
            env.job_control.wait_for_all().await;
            return;
        }
        let mut status = 0;
        for operand in &operands {
            let target = WaitTarget::parse(operand);
            let waited = match target {
                Some(target) => env.job_control.wait_for(target).await,
                None => None,
            };
            status = match (target, waited) {
                (_, Some(code)) => code,
                (Some(WaitTarget::Pid(pid)), None) => {
                    env.record_command_failure(
                        Diagnostic::command(
                            ErrorCode::NotFound,
                            format!("wait: pid {pid} is not a child of this shell"),
                        )
                        .with_status(fshell_core::diagnostic::ExitStatus::new(127)),
                    );
                    return;
                }
                _ => {
                    env.record_command_failure(
                        Diagnostic::command(
                            ErrorCode::NotFound,
                            format!("wait: {operand}: no such job"),
                        )
                        .with_status(fshell_core::diagnostic::ExitStatus::new(127)),
                    );
                    return;
                }
            };
        }
        env.report_stage_error_code(i64::from(status));
    });
    Ok(())
}

pub fn disown_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    _tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let (job_id, _, _) = resolve_job(&args, env, "disown")?;
    // Like every shell's, `disown` is silent.
    env.job_control.disown(job_id);
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::parse_signal_spec;
    use super::*;

    #[test]
    fn signal_spec_accepts_names_and_numbers() {
        assert_eq!(parse_signal_spec("9"), Some(9));
        assert_eq!(parse_signal_spec("KILL"), Some(libc::SIGKILL));
        assert_eq!(parse_signal_spec("SIGKILL"), Some(libc::SIGKILL));
        assert_eq!(parse_signal_spec("sigterm"), Some(libc::SIGTERM));
        assert_eq!(parse_signal_spec("TERM"), Some(libc::SIGTERM));
        assert_eq!(parse_signal_spec("15"), Some(15));
        assert_eq!(parse_signal_spec("BOGUS"), None);
        assert_eq!(parse_signal_spec(""), None);
    }

    #[tokio::test]
    async fn disown_releases_the_whole_pipeline_job() {
        let env = fshell_engine::Env::new();
        for pid in [10, 11] {
            env.job_control.add_process(fshell_engine::jobs::Launch {
                pgid: 10,
                pid,
                command: "sleep",
                last_stage: pid == 11,
                id: None,
                disposition: Disposition::Background,
            });
        }
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        crate::init(&env);
        let disown = env.get_builtin("disown").unwrap();
        disown(
            None,
            vec![Val::String("%1".to_string())],
            &env,
            tx.into(),
            None,
        )
        .unwrap();
        let jobs = env.job_control.jobs.read();
        assert_eq!(jobs.count(), 0, "a disowned job is no longer the user's");
        assert!(jobs.get(1).is_some_and(|job| job.disowned));
    }
}
