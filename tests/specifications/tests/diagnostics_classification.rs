// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The class of a failure decides what the shell does next: an engine failure
//! unwinds, a command failure leaves its status, an advisory changes neither,
//! and `errexit`/`pipefail` read the same classification.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;
use std::os::unix::fs::PermissionsExt;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn native(fixture: &ShellFixture, script: &str) -> io::Result<ProcessOutput> {
    command(fixture)?
        .args(["--native", "-c", script])
        .run()
        .map_err(io::Error::other)
}

fn stderr(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stderr).into_owned()
}

fn stdout(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stdout).into_owned()
}

#[test]
fn an_engine_failure_unwinds_the_script() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "let r = 1 / 0; echo unreachable")?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(stdout(&output), "", "{output:?}");
    assert!(stderr(&output).contains("FSH-MATH-001"), "{output:?}");
    fixture.close()
}

#[test]
fn a_command_failure_reports_and_carries_on_with_its_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "definitely_missing; echo after=$?")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "after=127\n", "{output:?}");
    assert!(stderr(&output).contains("FSH-EXEC-001"), "{output:?}");
    fixture.close()
}

#[test]
fn a_missing_command_leaves_status_127() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "definitely_missing")?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    fixture.close()
}

#[test]
fn a_command_that_cannot_execute_leaves_status_126() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = fixture.create_file("not-executable", b"#!/bin/sh\necho no\n")?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644))?;
    let output = native(&fixture, &script.to_string_lossy())?;
    assert_eq!(output.status.code(), Some(126), "{output:?}");
    assert!(stderr(&output).contains("FSH-EXEC-006"), "{output:?}");
    fixture.close()
}

#[test]
fn a_redirection_that_cannot_be_performed_fails_that_command() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let missing = fixture.workspace().join("missing-input");
    for script in [
        format!("cat < {}", missing.display()),
        format!("setopt pipefail; cat < {}", missing.display()),
    ] {
        let output = native(&fixture, &script)?;
        assert_eq!(output.status.code(), Some(1), "{script}: {output:?}");
        assert!(
            stderr(&output).contains("FSH-IO-007"),
            "{script}: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn logical_false_is_silent_and_sets_status_one() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "false; echo status=$?")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "status=1\n", "{output:?}");
    assert_eq!(stderr(&output), "", "{output:?}");
    fixture.close()
}

#[test]
fn pipefail_reads_an_earlier_stages_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let without = native(&fixture, "definitely_missing | count")?;
    assert_eq!(without.status.code(), Some(0), "{without:?}");
    assert_eq!(stdout(&without), "0\n", "{without:?}");

    let with = native(&fixture, "setopt pipefail; definitely_missing | count")?;
    assert_eq!(with.status.code(), Some(127), "{with:?}");
    fixture.close()
}

#[test]
fn errexit_ends_the_script_at_a_command_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "setopt errexit; definitely_missing; echo after")?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(stdout(&output), "", "{output:?}");
    fixture.close()
}

#[test]
fn a_denied_warning_is_a_command_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        r#"config set error_policy { "FSH-LNT-002": "deny" }; lint "echo hi |""#,
    )?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("FSH-LNT-002"), "{output:?}");
    fixture.close()
}

#[test]
fn an_allowed_warning_writes_nothing() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        r#"config set error_policy { "FSH-LNT-002": "allow" }; lint "echo hi |""#,
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(
        !stderr(&output).contains("FSH-LNT-002"),
        "an allowed diagnostic is silent: {output:?}"
    );
    fixture.close()
}

#[test]
fn an_implicit_declaration_is_a_note_policy_can_allow() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let interactive = |script: &str| {
        command(&fixture)?
            .args(["--native", "-i", "-c", script])
            .run()
            .map_err(io::Error::other)
    };
    let noted = interactive("x = 1; x = 2; echo $x")?;
    assert_eq!(noted.status.code(), Some(0), "{noted:?}");
    assert_eq!(stdout(&noted), "2\n");
    assert_eq!(
        stderr(&noted),
        "note[FSH-LNT-005]: `x=...` declared `x`\n  \
         help: bare assignment is kept for bash compatibility; prefer `let x = ...` for new variables\n"
    );
    let allowed =
        interactive(r#"config set error_policy { "FSH-LNT-005": "allow" }; y = 1; echo $y"#)?;
    assert_eq!(allowed.status.code(), Some(0), "{allowed:?}");
    assert_eq!(stdout(&allowed), "1\n");
    assert_eq!(stderr(&allowed), "");
    fixture.close()
}

#[test]
fn a_warning_never_replaces_last_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        r#"definitely_missing 2>/dev/null
let before = $last_error.code
lint "echo hi |" 2>/dev/null
echo $before $last_error.code"#,
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout(&output),
        "FSH-EXEC-001 FSH-EXEC-001\n",
        "a warning must not replace the last error: {output:?}"
    );
    fixture.close()
}

#[test]
fn policy_cannot_govern_an_engine_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        r#"config set error_policy { "FSH-MATH-001": "allow" }"#,
    )?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("FSH-CFG-001"), "{output:?}");
    fixture.close()
}

#[test]
fn a_saved_policy_applies_to_a_later_shell() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let saved = native(
        &fixture,
        r#"config set --save error_policy { "FSH-LNT-002": "deny" }"#,
    )?;
    assert_eq!(saved.status.code(), Some(0), "{saved:?}");
    let output = native(&fixture, r#"config reload; lint "echo hi |""#)?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("FSH-LNT-002"), "{output:?}");
    fixture.close()
}
