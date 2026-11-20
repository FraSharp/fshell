use crate::common;
use common::*;

#[tokio::test]
async fn test_destructive_rm_root_blocked_in_non_interactive() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();
    let (tx, _rx) = tokio::sync::mpsc::channel(100);

    // rm -rf / should be caught by check_destructive_command and blocked in non-interactive mode
    let res = fshell_bridge::run_external(
        "rm",
        vec![Val::String("-rf".into()), Val::String("/".into())],
        None,
        &env,
        tx.into(),
        false,
        None,
    )
    .await;

    assert!(
        res.is_err(),
        "expected rm -rf / to be blocked by safety guard"
    );
    let err_msg = res.unwrap_err().to_string();
    assert!(
        err_msg.contains("Dangerous operation")
            && err_msg.contains("blocked by default safety guard"),
        "unexpected error message: {err_msg}"
    );
}

#[tokio::test]
async fn test_safe_rm_target_allowed() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();
    let (tx, _rx) = tokio::sync::mpsc::channel(100);

    let temp_dir = tempfile::tempdir().unwrap();
    let temp_file = temp_dir.path().join("safe_test_file.txt");
    std::fs::write(&temp_file, "hello").unwrap();

    // rm on a regular local file should NOT be blocked by safety guard
    let res = fshell_bridge::run_external(
        "rm",
        vec![Val::String(temp_file.to_string_lossy().to_string())],
        None,
        &env,
        tx.into(),
        false,
        None,
    )
    .await;

    assert!(
        res.is_ok(),
        "expected regular rm on local file to succeed without prompt"
    );
}

#[tokio::test]
async fn test_unsetopt_confirm_destructive_allows_rm() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();
    let (tx, _rx) = tokio::sync::mpsc::channel(100);

    // Disable confirm_destructive
    {
        let mut opts = env.options.write();
        opts.confirm_destructive = false;
    }

    // Now rm -rf / non-existent target should not fail in the safety guard (it will proceed to spawn rm)
    // Note: rm -rf /non_existent_path_xyz
    let res = fshell_bridge::run_external(
        "rm",
        vec![
            Val::String("-rf".into()),
            Val::String("/tmp/non_existent_path_xyz_123".into()),
        ],
        None,
        &env,
        tx.into(),
        false,
        None,
    )
    .await;

    assert!(
        res.is_ok(),
        "expected unsetopt confirm_destructive to bypass safety guard"
    );
}

#[tokio::test]
async fn test_fsh_script_catches_destructive_command() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();

    // Sourcing or running a .fsh script with a destructive command
    let script = "rm -rf /";
    let res = fshell_engine::run_script(script, &env).await;

    assert!(
        res.is_err(),
        "expected .fsh script running rm -rf / to be blocked"
    );
    let err_str = res.unwrap_err().message().to_string();
    assert!(
        err_str.contains("Dangerous operation")
            && err_str.contains("blocked by default safety guard"),
        "expected safety guard error, got: {err_str}"
    );
}

#[tokio::test]
async fn test_fsh_script_catches_dd_raw_disk() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();

    let script = "dd \"if=/dev/zero\" \"of=/dev/sda\" \"bs=1M\" \"count=1\"";
    let res = fshell_engine::run_script(script, &env).await;

    assert!(res.is_err(), "expected dd of=/dev/sda to be blocked");
    let err_str = res.unwrap_err().message().to_string();
    assert!(
        err_str.contains("Dangerous operation") && err_str.contains("raw block device write"),
        "expected dd block device error, got: {err_str}"
    );
}

#[tokio::test]
async fn test_fsh_script_catches_mkfs() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();

    let script = "mkfs \"/dev/nvme0n1\"";
    let res = fshell_engine::run_script(script, &env).await;

    assert!(res.is_err(), "expected mkfs to be blocked");
    let err_str = res.unwrap_err().message().to_string();
    assert!(
        err_str.contains("Dangerous operation") && err_str.contains("disk formatting"),
        "expected mkfs error, got: {err_str}"
    );
}

#[tokio::test]
async fn test_fsh_script_catches_chmod_root() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();

    let script = "chmod -R 777 /";
    let res = fshell_engine::run_script(script, &env).await;

    assert!(res.is_err(), "expected chmod -R 777 / to be blocked");
    let err_str = res.unwrap_err().message().to_string();
    assert!(
        err_str.contains("Dangerous operation") && err_str.contains("recursive permission change"),
        "expected chmod error, got: {err_str}"
    );
}

#[tokio::test]
async fn test_fsh_script_allows_safe_commands_and_pipelines() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();

    let script = "let count = 42; echo \"the answer is ${count}\" | grep answer";
    let res = fshell_engine::run_script(script, &env).await;

    assert!(
        res.is_ok(),
        "expected safe fsh script with pipeline to succeed without prompt"
    );
}

#[cfg(feature = "sandbox")]
#[tokio::test]
async fn test_fsh_script_sandbox_off_bypass() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();

    let temp_dir = tempfile::tempdir().unwrap();
    let target = temp_dir.path().join("sandbox_off_file.txt");
    std::fs::write(&target, "test").unwrap();

    let script = format!("sandbox --off rm {}", target.display());
    let res = fshell_engine::run_script(&script, &env).await;

    assert!(res.is_ok(), "expected sandbox --off to run command cleanly");
    assert!(!target.exists(), "expected target file to be deleted");
}

#[tokio::test]
async fn test_fsh_script_setopt_sandbox_all_confines_external_command() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();

    // Enable sandbox_all
    {
        let mut opts = env.options.write();
        opts.sandbox_all = true;
    }

    // Now all external commands spawned inside scripts are sandboxed automatically
    let script = "touch /etc/fshell_sandbox_all_test";
    let res = fshell_engine::run_script(script, &env).await;

    assert!(
        res.is_err() || env.exit_code() != 0,
        "expected touch /etc to fail when sandbox_all is active"
    );
    assert!(!std::path::Path::new("/etc/fshell_sandbox_all_test").exists());
}
