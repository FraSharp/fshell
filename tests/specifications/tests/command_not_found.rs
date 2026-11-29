// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A command the shell cannot run fails with the status POSIX gives it and,
//! when a name is near enough, names the correction "did you mean" offers —
//! on every engine and wherever the shell runs, `-c` and scripts included.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture.command(shell_executable()?))
}

fn run(fixture: &ShellFixture, args: &[&str]) -> io::Result<ProcessOutput> {
    command(fixture)?
        .args(["--no-color"])
        .args(args)
        .run()
        .map_err(io::Error::other)
}

fn stderr(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stderr).into_owned()
}

#[test]
fn the_native_engine_offers_the_nearest_name() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--native", "-c", "ech hello"])?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        stderr(&output),
        "<command-line>:1:1: error[FSH-EXEC-001]: ech: command not found\n  \
         help: did you mean `echo`?\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn the_posix_engine_offers_the_nearest_name_after_its_own_wording() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--posix", "-c", "ech hello"])?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        stderr(&output),
        "ech: command not found\nhelp: did you mean `echo`?\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn auto_mode_offers_it_wherever_the_line_routes() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let trace = fixture.workspace().join("routing");
    let output = command(&fixture)?
        .env("FSH_ENGINE_TRACE", trace)
        .args(["--no-color", "-c", "ech hello"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(
        stderr(&output),
        "ech: command not found\nhelp: did you mean `echo`?\n",
        "{output:?}"
    );
    assert_eq!(
        fixture.read_file("routing")?,
        b"engine=posix reason=shell-syntax\n"
    );
    fixture.close()
}

#[test]
fn no_dym_keeps_the_report_to_the_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--no-dym", "--native", "-c", "ech hello"])?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(
        stderr(&output),
        "<command-line>:1:1: error[FSH-EXEC-001]: ech: command not found\n",
        "{output:?}"
    );
    fixture.close()
}

/// The blocking form asks before it runs a correction, and nothing in `-c`
/// could answer: the report is the deferred one, without a question.
#[test]
fn the_blocking_mode_does_not_ask_without_a_prompt() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &[
            "--suggestion-mode",
            "blocking",
            "--native",
            "-c",
            "ech hello",
        ],
    )?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(
        stderr(&output),
        "<command-line>:1:1: error[FSH-EXEC-001]: ech: command not found\n  \
         help: did you mean `echo`?\n",
        "{output:?}"
    );
    fixture.close()
}
