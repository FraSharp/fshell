//! `jobs` lists the shell's jobs, one line per job however many processes
//! it runs, with whether it runs or is suspended; a disowned job is the
//! shell's no longer.

use fshell_engine::jobs::{Disposition, Launch, ProcessState};
use fshell_engine::{Env, PipelinePayload};

fn shell() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env
}

fn background(env: &Env, pgid: i32, pid: i32, command: &str, last_stage: bool) -> usize {
    env.job_control.add_process(Launch {
        pgid,
        pid,
        command,
        last_stage,
        id: None,
        disposition: Disposition::Background,
    })
}

async fn jobs(env: &Env) -> Vec<String> {
    let handler = env.get_builtin("jobs").expect("jobs is registered");
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    handler(None, Vec::new(), env, tx.into(), None).expect("jobs runs");
    let mut lines = Vec::new();
    while let Some(payload) = rx.recv().await {
        if let PipelinePayload::Data(line) = payload {
            lines.push(line.to_text());
        }
    }
    lines
}

#[tokio::test]
async fn each_job_is_one_line_with_its_state() {
    let env = shell();
    background(&env, 1001, 1001, "sleep 100", true);
    background(&env, 1002, 1002, "compute", true);
    env.job_control.record(
        1002,
        ProcessState::Stopped {
            signal: libc::SIGTSTP,
        },
    );
    background(&env, 3001, 3001, "producer", false);
    background(&env, 3001, 3002, "consumer", true);
    assert_eq!(
        jobs(&env).await,
        vec![
            "[  1] Running    sleep 100",
            "[  2] Suspended  compute",
            "[  3] Running    producer | consumer",
        ]
    );
}

#[tokio::test]
async fn a_disowned_job_is_not_listed() {
    let env = shell();
    let id = background(&env, 2001, 2001, "daemon", true);
    env.job_control.disown(id);
    assert_eq!(jobs(&env).await, Vec::<String>::new());
}
