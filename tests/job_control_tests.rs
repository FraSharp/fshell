use crate::common;
use common::*;
use fshell_core::Val;
use fshell_engine::jobs::{Disposition, Launch, ProcessState};
use fshell_engine::run_script;

// ---------------------------------------------------------------------------
// 1. Job Control State & Builtins
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_job_control_registration_and_jobs_builtin() {
    let env = setup_test_env();

    // Register a running background job and a stopped one
    env.job_control.add_process(Launch {
        pgid: 1001,
        pid: 1001,
        command: "sleep 100",
        last_stage: true,
        id: None,
        disposition: Disposition::Background,
    });
    env.job_control.add_process(Launch {
        pgid: 1002,
        pid: 1002,
        command: "compute_task",
        last_stage: true,
        id: None,
        disposition: Disposition::Background,
    });
    env.job_control.record(
        1002,
        ProcessState::Stopped {
            signal: libc::SIGTSTP,
        },
    );

    let script = r#"
let jobs_output = (jobs)
"#;
    run_script(script, &env).await.unwrap();

    let vars = env.vars.read();
    if let Some(Val::List(items)) = vars.get("jobs_output") {
        let texts: Vec<String> = items.iter().map(|v| v.to_text()).collect();
        assert!(
            texts
                .iter()
                .any(|t| t.contains("[  1] Running    sleep 100"))
        );
        assert!(
            texts
                .iter()
                .any(|t| t.contains("[  2] Suspended  compute_task"))
        );
    } else {
        panic!("Expected List of jobs output");
    }
}

#[tokio::test]
async fn test_pipeline_processes_are_listed_as_one_job() {
    let env = setup_test_env();
    env.job_control.add_process(Launch {
        pgid: 3001,
        pid: 3001,
        command: "producer",
        last_stage: false,
        id: None,
        disposition: Disposition::Background,
    });
    env.job_control.add_process(Launch {
        pgid: 3001,
        pid: 3002,
        command: "consumer",
        last_stage: true,
        id: None,
        disposition: Disposition::Background,
    });

    run_script("let jobs_output = (jobs)", &env).await.unwrap();

    let vars = env.vars.read();
    let Some(Val::List(items)) = vars.get("jobs_output") else {
        panic!("Expected jobs output list");
    };
    assert_eq!(items.len(), 1, "pipeline stages should appear as one job");
    assert!(items[0].to_text().contains("producer | consumer"));
}

#[tokio::test]
async fn test_disowned_jobs_excluded_from_listing() {
    let env = setup_test_env();

    let id = env.job_control.add_process(Launch {
        pgid: 2001,
        pid: 2001,
        command: "daemon_proc",
        last_stage: true,
        id: None,
        disposition: Disposition::Background,
    });
    env.job_control.disown(id);

    let script = r#"
let jobs_output = (jobs)
"#;
    run_script(script, &env).await.unwrap();

    let vars = env.vars.read();
    if let Some(Val::List(items)) = vars.get("jobs_output") {
        assert!(
            items.is_empty(),
            "Disowned job should not appear in jobs listing"
        );
    }
}

#[tokio::test]
async fn test_foreground_job_state_tracking() {
    let env = setup_test_env();

    assert_eq!(*env.job_control.fg_mutex.lock(), None);

    env.set_foreground_job(Some(42)).unwrap();
    assert_eq!(*env.job_control.fg_mutex.lock(), Some(42));

    env.set_foreground_job(None).unwrap();
    assert_eq!(*env.job_control.fg_mutex.lock(), None);
}

// ---------------------------------------------------------------------------
// 2. POSIX Background Job Spawning (`&`)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_posix_background_operator_spawns_asynchronously() {
    let env = setup_test_env();
    let script = r#"
sh {
    sleep 0.05 &
    BG_PID=$!
}
"#;
    run_script(script, &env).await.unwrap();

    let vars = env.vars.read();
    assert!(vars.get("BG_PID").is_some());
}
