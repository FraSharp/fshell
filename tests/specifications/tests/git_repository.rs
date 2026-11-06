//! The typed `git` surface: repository facts as records, and everything the
//! builtin does not implement still reaching the utility on PATH.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use serde_json::Value;
use std::io;
use std::path::Path;
use std::process::Command;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn run(fixture: &ShellFixture, script: &str) -> io::Result<ProcessOutput> {
    command(fixture)?
        .args(["--native", "-c", script])
        .run()
        .map_err(io::Error::other)
}

fn stdout(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stdout).into_owned()
}

fn stderr(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stderr).into_owned()
}

fn records(output: &ProcessOutput) -> Vec<Value> {
    stdout(output)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("git emits one JSON record per line"))
        .collect()
}

/// Run the utility for fixture setup, with the same isolated environment the
/// specifications use.
fn git(
    fixture: &ShellFixture,
    directory: &Path,
    args: &[&str],
) -> io::Result<std::process::Output> {
    Command::new("git")
        .current_dir(directory)
        .env_clear()
        .env("HOME", fixture.home())
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("LANG", "C")
        .args(args)
        .output()
}

fn repository(fixture: &ShellFixture) -> io::Result<()> {
    fixture.create_file("tracked.txt", b"first\n")?;
    let workspace = fixture.workspace();
    for args in [
        vec!["-c", "init.defaultBranch=main", "init", "--quiet"],
        vec!["add", "tracked.txt"],
        vec![
            "-c",
            "user.name=Specification",
            "-c",
            "user.email=spec@example.com",
            "commit",
            "--quiet",
            "-m",
            "first commit",
        ],
    ] {
        let output = git(fixture, &workspace, &args)?;
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

#[test]
fn a_modified_file_reports_its_worktree_change() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    std::fs::write(fixture.workspace().join("tracked.txt"), b"changed\n")?;

    let output = run(&fixture, "git status | limit 50")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let records = records(&output);
    let tracked = records
        .iter()
        .find(|record| record["path"] == "tracked.txt")
        .expect("the modified file is reported");
    assert_eq!(tracked["status"], "modified");
    assert_eq!(tracked["worktree"], "modified");
    assert_eq!(tracked["staged"], "");
    fixture.close()
}

#[test]
fn listing_records_carry_each_entry_s_git_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    fixture.create_file(".gitignore", b"ignored.txt\n")?;
    fixture.create_file("ignored.txt", b"ignored\n")?;
    fixture.create_file("loose.txt", b"loose\n")?;
    std::fs::write(fixture.workspace().join("tracked.txt"), b"changed\n")?;

    let output = run(&fixture, "ls | map name git_status | @json")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        records(&output),
        [
            serde_json::json!({"name": "ignored.txt", "git_status": "ignored"}),
            serde_json::json!({"name": "loose.txt", "git_status": "untracked"}),
            serde_json::json!({"name": "tracked.txt", "git_status": "modified"}),
        ]
    );
    fixture.close()
}

#[test]
fn a_listing_outside_a_repository_has_no_git_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("plain.txt", b"plain\n")?;
    let output = run(&fixture, "ls | map name git_status | @json")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        records(&output),
        [serde_json::json!({"name": "plain.txt", "git_status": null})]
    );
    fixture.close()
}

#[test]
fn a_staged_file_and_an_untracked_file_are_distinguished() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    fixture.create_file("staged.txt", b"staged\n")?;
    fixture.create_file("untracked.txt", b"loose\n")?;
    let output = git(&fixture, &fixture.workspace(), &["add", "staged.txt"])?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let records = records(&run(&fixture, "git status | limit 50")?);
    let staged = records
        .iter()
        .find(|record| record["path"] == "staged.txt")
        .expect("the staged file is reported");
    assert_eq!(staged["staged"], "added");
    assert_eq!(staged["worktree"], "");

    let loose = records
        .iter()
        .find(|record| record["path"] == "untracked.txt")
        .expect("the untracked file is reported");
    assert_eq!(loose["status"], "untracked");
    fixture.close()
}

#[test]
fn an_ignored_path_is_not_a_change() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    fixture.create_file(".gitignore", b"ignored.txt\n")?;
    fixture.create_file("ignored.txt", b"noise\n")?;
    let records = records(&run(&fixture, "git status | limit 50")?);
    assert!(
        records.iter().all(|record| record["path"] != "ignored.txt"),
        "{records:?}"
    );
    assert!(
        records.iter().any(|record| record["path"] == ".gitignore"),
        "the untracked ignore file is still a change: {records:?}"
    );
    fixture.close()
}

#[test]
fn branch_and_head_describe_the_current_ref() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;

    let branches = records(&run(&fixture, "git branch | limit 50")?);
    let main = branches
        .iter()
        .find(|record| record["name"] == "main")
        .expect("the current branch is reported");
    assert_eq!(main["current"], true);
    assert_eq!(main["ahead"], 0);
    assert!(main["oid"].as_str().is_some_and(|oid| oid.len() == 40));

    let head = records(&run(&fixture, "git head")?);
    assert_eq!(head[0]["branch"], "main");
    assert_eq!(head[0]["detached"], false);
    assert_eq!(head[0]["label"], "main");
    fixture.close()
}

#[test]
fn log_walks_the_requested_number_of_commits() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    fixture.create_file("second.txt", b"second\n")?;
    for args in [
        vec!["add", "second.txt"],
        vec![
            "-c",
            "user.name=Specification",
            "-c",
            "user.email=spec@example.com",
            "commit",
            "--quiet",
            "-m",
            "second commit",
        ],
    ] {
        let output = git(&fixture, &fixture.workspace(), &args)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let newest = records(&run(&fixture, "git log 1 | limit 10")?);
    assert_eq!(newest.len(), 1, "{newest:?}");
    assert_eq!(newest[0]["subject"], "second commit");
    assert_eq!(newest[0]["author"], "Specification");
    assert_eq!(newest[0]["email"], "spec@example.com");
    assert!(
        newest[0]["time"]
            .as_str()
            .is_some_and(|time| time.contains('T')),
        "the commit time is a typed timestamp: {newest:?}"
    );

    assert_eq!(records(&run(&fixture, "git log -n 2 | limit 10")?).len(), 2);
    assert_eq!(records(&run(&fixture, "git log | limit 10")?).len(), 2);
    fixture.close()
}

#[test]
fn outside_a_repository_the_command_fails_like_git() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // Captured, so the builtin answers rather than the utility.
    let output = run(&fixture, "let records = $(git status)")?;
    assert_eq!(output.status.code(), Some(128), "{output:?}");
    assert!(
        stderr(&output).contains("not inside a repository"),
        "{}",
        stderr(&output)
    );
    fixture.close()
}

#[test]
fn output_nothing_consumes_is_presented_by_the_utility() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    std::fs::write(fixture.workspace().join("tracked.txt"), b"changed\n")?;

    // The records exist for the shell to consume; read as they are, `git log`
    // is git's own, whole messages included.
    for subcommand in ["log", "status", "branch"] {
        let expected = git(&fixture, &fixture.workspace(), &[subcommand])?;
        assert!(expected.status.success(), "{expected:?}");
        let output = run(&fixture, &format!("git {subcommand}"))?;
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(
            stdout(&output),
            String::from_utf8_lossy(&expected.stdout),
            "git {subcommand}"
        );
    }

    // `git log 1` is the builtin's own form, which git rejects, so the builtin
    // prints what `git log -n 1` would, a paragraphed message included.
    fixture.create_file("second.txt", b"second\n")?;
    for args in [
        vec!["add", "second.txt"],
        vec![
            "-c",
            "user.name=Specification",
            "-c",
            "user.email=spec@example.com",
            "commit",
            "--quiet",
            "-m",
            "second: a subject",
            "-m",
            "a body\nacross lines",
            "-m",
            "- and a list;\n- of edits.",
        ],
    ] {
        let output = git(&fixture, &fixture.workspace(), &args)?;
        assert!(output.status.success(), "{output:?}");
    }
    let expected = git(&fixture, &fixture.workspace(), &["log", "-n", "1"])?;
    let output = run(&fixture, "git log 1")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), String::from_utf8_lossy(&expected.stdout));

    // `git head` is the builtin's alone, so it answers wherever it runs.
    assert_eq!(records(&run(&fixture, "git head")?)[0]["branch"], "main");
    fixture.close()
}

#[test]
fn a_subcommand_the_builtin_does_not_implement_reaches_the_utility() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    std::fs::write(fixture.workspace().join("tracked.txt"), b"changed\n")?;

    // `--porcelain` is the utility's output contract, so the builtin hands the
    // invocation over and the utility's text reaches the terminal unchanged.
    let output = run(&fixture, "git status --porcelain")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let printed = stdout(&output);
    assert_eq!(printed, " M tracked.txt\n", "{printed:?}");
    fixture.close()
}
