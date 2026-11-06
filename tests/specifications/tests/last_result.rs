//! `_` names the last value a statement produced, so a result can be re-used
//! without running the command that produced it again.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;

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

#[test]
fn a_declaration_binds_the_underscore_variable() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "let rows = [1, 2, 3]\n$_ | count")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output).trim(), "3");
    fixture.close()
}

#[test]
fn a_captured_pipeline_is_reachable_through_the_underscore_variable() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.txt", b"a")?;
    fixture.create_file("b.txt", b"bb")?;
    let output = run(
        &fixture,
        "let listing = ls | sort name\n$_ | map name | count",
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output).trim(), "2");
    fixture.close()
}

#[test]
fn an_expression_statement_binds_the_value_it_produced() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "1 + 2\necho value=$_")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "3\nvalue=3\n");
    fixture.close()
}

#[test]
fn a_later_result_replaces_the_earlier_one() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "let first = 1\nlet second = 2\necho $_")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "2\n");
    fixture.close()
}

#[test]
fn a_command_that_emits_no_result_leaves_the_binding_alone() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("empty.txt", b"")?;
    let output = run(&fixture, "let kept = [7, 8]\ncat empty.txt\n$_ | count")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output).trim(), "2");
    fixture.close()
}

/// An assignment publishes its value the same way a declaration does. The
/// synchronous statement path and the asynchronous one (taken when the right
/// side has a command substitution) must agree on that.
#[test]
fn an_assignment_binds_the_value_it_produced() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "x = 1\necho value=$_")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "value=1\n");
    let output = run(&fixture, "x = $(printf 5)\necho value=$_")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "value=5\n");
    fixture.close()
}
