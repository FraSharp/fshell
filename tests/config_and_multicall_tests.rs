#![allow(
    clippy::await_holding_lock,
    unused_must_use,
    unused_imports,
    clippy::needless_borrow
)]

use crate::common;
use common::*;
use fshell_core::{Expr, ResourceHandle, Stmt};
use fshell_engine::{EngineError, ReactiveEvent, execute_pipeline};
use std::path::PathBuf;

#[tokio::test]
async fn test_s035_setopt_options() {
    let _guard = ProcessLockGuard::acquire();
    let env = setup_test_env();

    // 1. Test nounset
    {
        // Default is true (VariableNotFound error)
        let mut parser = Parser::new("$nonexistent_var");
        let stmts = parser.parse_statements().unwrap();
        let res = eval_stmt(&stmts[0], &env, false).await;
        assert_eq!(
            res.expect_err("undefined binding").code(),
            fshell_core::diagnostic::ErrorCode::VariableNotFound
        );

        // Unsetopt nounset
        let mut parser = Parser::new("unsetopt nounset");
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();

        // Now returns null
        let mut parser = Parser::new("let check = $nonexistent_var");
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();
        let vars = env.vars.read();
        assert_eq!(vars.get("check"), Some(&Val::Null));
    }

    // 2. Test errexit
    {
        // Enable errexit
        let mut parser = Parser::new("setopt errexit");
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();

        // A statement that fails with non-zero exit status (e.g. 1 == 2 which returns false/exit code 1) should raise Exit
        let mut parser = Parser::new("1 == 2");
        let stmts = parser.parse_statements().unwrap();
        let res = eval_stmt(&stmts[0], &env, false).await;
        assert!(matches!(res, Ok(fshell_engine::Flow::Exit(1))));
    }

    // 3. Test noclobber
    {
        let temp_dir = std::env::temp_dir();
        let temp_file = temp_dir.join(format!("noclobber_test_{}.txt", std::process::id()));
        std::fs::write(&temp_file, "hello").unwrap();

        // Grant capabilities for the temp file
        {
            let mut caps = env.caps.caps.write();
            caps.grant(ResourceHandle::WriteDir(temp_dir.clone()));
            caps.grant(ResourceHandle::WriteFile(temp_file.clone()));
            caps.grant(ResourceHandle::ReadFile(temp_file.clone()));
        }

        // Default: noclobber is false, we can overwrite it
        let script = format!(
            "let val1 = \"world\"; $val1 > \"{}\"",
            temp_file.to_string_lossy().escape_default()
        );
        let mut parser = Parser::new(&script);
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();
        eval_stmt(&stmts[1], &env, false).await.unwrap();
        assert_eq!(std::fs::read_to_string(&temp_file).unwrap(), "world\n");

        // Setopt noclobber
        let mut parser = Parser::new("setopt noclobber");
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();

        // Now redirect fails — with errexit still enabled this surfaces as Flow::Exit, otherwise as Err
        let script = format!(
            "let val2 = \"world2\"; $val2 > \"{}\"",
            temp_file.to_string_lossy().escape_default()
        );
        let mut parser = Parser::new(&script);
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();
        let res = eval_stmt(&stmts[1], &env, false).await;
        assert!(matches!(
            res,
            Err(_) | Ok(fshell_engine::Flow::Exit(_)) | Ok(fshell_engine::Flow::ConditionFalse)
        ));

        // Append redirection should still work
        let script = format!(
            "let val3 = \"world3\"; $val3 >> \"{}\"",
            temp_file.to_string_lossy().escape_default()
        );
        let mut parser = Parser::new(&script);
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();
        eval_stmt(&stmts[1], &env, false).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(&temp_file).unwrap(),
            "world\nworld3\n"
        );

        std::fs::remove_file(temp_file).unwrap();
    }

    // 4. Test noexec
    {
        // Enable noexec
        let mut parser = Parser::new("setopt noexec");
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();

        // Check that variable assignment is NOT executed when run via run_script
        fshell_engine::run_script("let noexec_val = 100", &env)
            .await
            .unwrap();

        let vars = env.vars.read();
        assert!(vars.get("noexec_val").is_none());
    }

    // 5. Test autopushd & cdable_vars
    {
        // Setup options
        {
            let mut opts = env.options.write();
            opts.autopushd = true;
            opts.cdable_vars = true;
        }

        let orig_dir = std::env::current_dir().unwrap();

        // Set variable pointing to temp directory
        let temp_dir = std::env::temp_dir();
        let target_dir = temp_dir.join(format!("autopushd_test_{}", std::process::id()));
        std::fs::create_dir_all(&target_dir).unwrap();

        {
            let mut vars = env.vars.write();
            vars.insert(
                "MY_TARGET_DIR".to_string(),
                Val::String(target_dir.to_string_lossy().to_string()),
            );
        }

        // Run cd with a variable name directly
        let mut parser = Parser::new("cd MY_TARGET_DIR");
        let stmts = parser.parse_statements().unwrap();
        eval_stmt(&stmts[0], &env, false).await.unwrap();

        // DIRSTACK should contain the previous directory
        let vars = env.vars.read();
        if let Some(Val::List(dirstack)) = vars.get("DIRSTACK") {
            assert!(!dirstack.is_empty());
        } else {
            panic!("DIRSTACK not found or not a list");
        }

        let _ = std::env::set_current_dir(orig_dir);
        std::fs::remove_dir(target_dir).unwrap();
    }
}

// === Shell Parity Features Integration Tests ===

// === Multicall Binaries Integration Tests ===

#[test]
fn test_multicall_unknown_utility() {
    let (cmd, _symlink) = FshCmd::multicall("foo_unknown");
    let output = cmd.run().expect("failed to execute multicall binary");
    output
        .assert_failure()
        .assert_stderr_contains("not available as a standalone utility");
}

#[test]
fn test_multicall_ls_basic() {
    let (cmd, _symlink) = FshCmd::multicall("ls");
    let test_dir = cmd.temp_path().join("testdir");
    std::fs::create_dir(&test_dir).unwrap();
    std::fs::write(test_dir.join("a.txt"), b"hello").unwrap();
    std::fs::write(test_dir.join("b.txt"), b"world").unwrap();

    let output = cmd
        .arg(&test_dir)
        .run()
        .expect("multicall ls execution failed");

    output
        .assert_success()
        .assert_stdout_contains("a.txt")
        .assert_stdout_contains("b.txt");
}

#[test]
fn test_multicall_ls_error() {
    let (cmd, _symlink) = FshCmd::multicall("ls");
    let output = cmd
        .arg("nonexistent_path_xyz")
        .run()
        .expect("multicall ls execution failed");

    output
        .assert_failure()
        .assert_stderr_contains("nonexistent");
}

#[test]
fn test_multicall_ls_tree() {
    let (cmd, _symlink) = FshCmd::multicall("ls");
    let test_dir = cmd.temp_path().join("tree_test");
    std::fs::create_dir_all(test_dir.join("sub")).unwrap();
    std::fs::write(test_dir.join("root.txt"), b"root").unwrap();
    std::fs::write(test_dir.join("sub").join("nested.txt"), b"nested").unwrap();

    let output = cmd
        .arg("--tree")
        .arg(&test_dir)
        .run()
        .expect("multicall ls --tree execution failed");

    output
        .assert_success()
        .assert_stdout_contains("root.txt")
        .assert_stdout_contains("nested.txt");
}

#[test]
fn test_multicall_ls_tree_excludes_directories_at_any_depth() {
    let (cmd, _symlink) = FshCmd::multicall("ls");
    let test_dir = cmd.temp_path().join("tree_exclude_test");
    std::fs::create_dir_all(test_dir.join("keep").join("cache")).unwrap();
    std::fs::create_dir_all(test_dir.join("cache")).unwrap();
    std::fs::write(test_dir.join("keep").join("visible.txt"), b"visible").unwrap();
    std::fs::write(test_dir.join("cache").join("hidden.txt"), b"hidden").unwrap();

    let output = cmd
        .arg("--tree")
        .arg("--exclude")
        .arg("cache")
        .arg(&test_dir)
        .run()
        .expect("multicall ls --tree --exclude execution failed");

    output
        .assert_success()
        .assert_stdout_contains("visible.txt");
    assert!(!output.stdout.contains("hidden.txt"));
    assert!(
        !output
            .stdout
            .lines()
            .any(|line| line.trim_end().ends_with("cache"))
    );
}

#[test]
fn test_multicall_ls_pipe_strips_ansi() {
    let (cmd, _symlink) = FshCmd::multicall("ls");
    let test_dir = cmd.temp_path().join("pipe_test");
    std::fs::create_dir(&test_dir).unwrap();
    std::fs::write(test_dir.join("file.txt"), b"data").unwrap();

    let output = cmd
        .arg(&test_dir)
        .run()
        .expect("multicall ls execution failed");

    output.assert_success().assert_stdout_contains("file.txt");
    assert!(!output.stdout.contains("\x1b["));
}
