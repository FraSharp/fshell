use crate::common;
use common::*;
use fshell_engine::run_script;

static TEST_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------------------
// 1. History Logging & Querying
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_sqlite_history_insert_and_query() {
    let _lock = TEST_MUTEX.lock().await;
    let temp_dir = tempfile::tempdir().unwrap();
    let store =
        fshell_history::HistoryStore::open(temp_dir.path().join("test_history.db")).unwrap();

    for (command, timestamp_ms) in [("cargo test --all", 1_000_000), ("git status", 1_005_000)] {
        store
            .record(&fshell_history::NewEntry {
                command,
                timestamp_ms,
                invocation: fshell_history::Invocation::Interactive,
                origin: &fshell_history::Origin {
                    cwd: "/home/user/project".to_string(),
                    session_id: "sess-1".to_string(),
                    hostname: "test-host".to_string(),
                    username: "test-user".to_string(),
                },
            })
            .unwrap()
            .finish(0);
    }

    let all_entries = store
        .query(&fshell_history::HistoryQuery::latest(10))
        .unwrap();
    assert_eq!(all_entries.len(), 2);
    // Ordered by timestamp desc
    assert_eq!(all_entries[0].command, "git status");
    assert_eq!(all_entries[1].command, "cargo test --all");

    // Filter by command pattern
    let filtered = store
        .query(&fshell_history::HistoryQuery {
            limit: Some(10),
            command: Some("cargo".into()),
            ..fshell_history::HistoryQuery::default()
        })
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].command, "cargo test --all");
}

// ---------------------------------------------------------------------------
// 2. Frecency Directory Tracking & Scoring
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_frecency_recording_and_matching() {
    let env = setup_test_env();

    let temp_dir = tempfile::tempdir().unwrap();
    let dir_a = temp_dir.path().join("dev_rust_my_project");
    let dir_b = temp_dir.path().join("dev_python_script_tool");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let dir_a_str = dir_a.to_string_lossy();
    let dir_b_str = dir_b.to_string_lossy();

    // Record visits
    let script = format!(
        r#"
cd "{dir_a_str}"
cd "{dir_b_str}"
cd "{dir_a_str}"
"#
    );
    run_script(&script, &env).await.unwrap();

    let current_dir = env.cwd();
    // Resolve canonicalized paths to match MacOS symlink /var vs /private/var
    assert_eq!(
        current_dir.canonicalize().unwrap_or(current_dir),
        dir_a.canonicalize().unwrap_or(dir_a)
    );
}
