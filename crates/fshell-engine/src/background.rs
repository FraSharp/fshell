// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Child `fsh` processes for POSIX background jobs and subshells.
//!
//! POSIX `&` and `( … )` run in a real child process so that `$!`, `wait`,
//! `kill`, `jobs`, `fg`/`bg` have standard semantics: there is a genuine PID to
//! signal and reap, and the body is isolated from the parent's variables
//! exactly like a forked subshell.
//!
//! The child is another `fsh` process. It receives the parent environment and
//! the already-parsed program in one private handoff file.

use crate::handoff::HandoffState;
use crate::jobs::{Disposition, Launch};
use crate::{EngineError, Env};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static BG_SEQ: AtomicU64 = AtomicU64::new(0);

fn generic(message: String) -> EngineError {
    EngineError::Generic {
        message,
        span: None,
    }
}

/// Best-effort removal of child-shell files left behind when a shell exited
/// while its jobs were still running. Scoped to the files this module writes.
fn sweep_stale(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let Some(cutoff) =
        std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(3600))
    else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("bg-") {
            continue;
        }
        if let Ok(modified) = entry.metadata().and_then(|m| m.modified())
            && modified < cutoff
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What a child shell runs: a program the parent already parsed, never source
/// text. Re-rendering parsed shell code as text cannot be done faithfully
/// (here-document bodies, for one, must follow the line that names them).
pub enum ChildPayload {
    /// A POSIX program serialized by the POSIX engine.
    PosixProgram(String),
    /// Native statements, run by the native engine in the child.
    NativeProgram(String),
}

impl ChildPayload {
    /// Native statements as a payload.
    pub fn native(stmts: &[fshell_core::Stmt]) -> Result<Self, EngineError> {
        serde_json::to_string(stmts)
            .map(ChildPayload::NativeProgram)
            .map_err(|e| generic(format!("child shell: cannot serialize program: {e}")))
    }

    fn kind(&self) -> &'static str {
        match self {
            ChildPayload::PosixProgram(_) => POSIX_KIND,
            ChildPayload::NativeProgram(_) => NATIVE_KIND,
        }
    }

    fn program(&self) -> &str {
        match self {
            ChildPayload::PosixProgram(program) | ChildPayload::NativeProgram(program) => program,
        }
    }
}

const HANDOFF_MAGIC: &str = "fsh-child-1";
const POSIX_KIND: &str = "posix";
const NATIVE_KIND: &str = "native";

/// A child handoff read back by the child: the parent's state and the program
/// to run in it.
pub struct ChildHandoff {
    pub state: HandoffState,
    pub payload: ChildPayload,
}

/// Read the handoff a parent wrote with [`prepare_child`] and remove it: it is
/// meant for exactly one reader.
///
/// The file is three parts: a header line naming the program kind, the state
/// as one line of JSON, and the program itself up to the end of the file.
pub fn read_child_handoff(path: &Path) -> Result<ChildHandoff, String> {
    let content = std::fs::read_to_string(path);
    let _ = std::fs::remove_file(path);
    let content = content.map_err(|e| format!("cannot read child handoff: {e}"))?;
    let malformed = || "malformed child handoff".to_string();
    let (header, rest) = content.split_once('\n').ok_or_else(malformed)?;
    let (state, program) = rest.split_once('\n').ok_or_else(malformed)?;
    let kind = header
        .strip_prefix(HANDOFF_MAGIC)
        .and_then(|kind| kind.strip_prefix(' '))
        .ok_or_else(malformed)?;
    let state: HandoffState =
        serde_json::from_str(state).map_err(|e| format!("malformed child state: {e}"))?;
    let program = program.to_string();
    let payload = match kind {
        POSIX_KIND => ChildPayload::PosixProgram(program),
        NATIVE_KIND => ChildPayload::NativeProgram(program),
        _ => return Err(malformed()),
    };
    Ok(ChildHandoff { state, payload })
}

/// The PID `$$` reports: the shell's own, which a subshell process inherits
/// from its parent rather than reporting its own.
pub fn shell_pid() -> u32 {
    *SHELL_PID.get_or_init(std::process::id)
}

/// Adopt the parent shell's PID as `$$`. Only a child shell calls this, once,
/// before evaluating anything.
pub fn inherit_shell_pid(pid: u32) {
    let _ = SHELL_PID.set(pid);
}

static SHELL_PID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// A child `fsh` invocation prepared to run a program.
pub struct ChildLaunch {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// The handoff file. The child removes it once read; the parent removes
    /// it after the child exits, in case the child never got that far.
    pub handoff: PathBuf,
}

/// Write `payload` and the current environment to one private handoff file and
/// describe the child `fsh` invocation that runs it.
pub fn prepare_child(payload: &ChildPayload, env: &Env) -> Result<ChildLaunch, EngineError> {
    let dir = crate::handoff::private_dir().map_err(|e| generic(format!("child shell: {e}")))?;
    static SWEEP: std::sync::Once = std::sync::Once::new();
    SWEEP.call_once(|| sweep_stale(&dir));

    let state = serde_json::to_string(&HandoffState::capture(env))
        .map_err(|e| generic(format!("child shell: cannot serialize state: {e}")))?;
    let program = payload.program();
    let mut content = String::with_capacity(HANDOFF_MAGIC.len() + state.len() + program.len() + 16);
    content.push_str(HANDOFF_MAGIC);
    content.push(' ');
    content.push_str(payload.kind());
    content.push('\n');
    content.push_str(&state);
    content.push('\n');
    content.push_str(program);

    let handoff = dir.join(format!(
        "bg-{}-{}.handoff",
        std::process::id(),
        BG_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    crate::handoff::write_private(&handoff, content.as_bytes())
        .map_err(|e| generic(format!("child shell: {e}")))?;

    Ok(ChildLaunch {
        program: crate::exe::resolve_exe(),
        args: vec!["--child".into(), handoff.clone().into()],
        handoff,
    })
}

/// Spawn `source` as a background job (POSIX mode) and return its PID.
///
/// Registers the job in the shared job table and records it as `$!`.
pub fn spawn_background(
    payload: &ChildPayload,
    label: &str,
    env: &Env,
) -> Result<i32, EngineError> {
    let launch = prepare_child(payload, env)?;

    let cleanup = |message: String| {
        let _ = std::fs::remove_file(&launch.handoff);
        generic(message)
    };
    let mut cmd = std::process::Command::new(&launch.program);
    cmd.args(&launch.args);
    // The job inherits the shell's descriptors, except that without job
    // control POSIX gives an asynchronous list /dev/null as standard input.
    let mut table = env.descriptors.read().clone();
    table.close(0);
    crate::descriptors::ChildDescriptors::prepare(&table)
        .and_then(|prepared| prepared.attach(&mut cmd))
        .map_err(|e| cleanup(format!("background: cannot set up descriptors: {e}")))?;
    // Its own process group, so it can be signalled as a unit.
    crate::job_control::configure_child_launch(&mut cmd, 0, false);
    let spawned = {
        let _launch = crate::job_control::launch_guard();
        cmd.spawn()
    };
    drop(cmd);
    let child = spawned.map_err(|e| cleanup(format!("background: cannot start job: {e}")))?;
    let pid = child.id() as i32;
    // The job's watcher reaps it; the handle is only the spawn result.
    drop(child);

    let job_id = env.job_control.add_process(Launch {
        pgid: pid,
        pid,
        command: label,
        last_stage: true,
        id: None,
        disposition: Disposition::Background,
    });
    env.last_bg_pid.store(pid, Ordering::Relaxed);
    let handoff = launch.handoff;
    crate::jobs::watch(env.clone(), job_id, pid, move || {
        let _ = std::fs::remove_file(&handoff);
    });

    Ok(pid)
}
