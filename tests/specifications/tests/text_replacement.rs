//! `replace` rewrites every occurrence of a text in the files it is given,
//! reporting each file it changes, and with `--dry-run` only reports.
#![cfg(feature = "replace")]

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use std::io;

fn run(fixture: &ShellFixture, script: &str) -> io::Result<ProcessOutput> {
    fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native", "-c", script])
        .run()
        .map_err(io::Error::other)
}

fn assert_prints(fixture: &ShellFixture, script: &str, stdout: &str) -> io::Result<()> {
    let output = run(fixture, script)?;
    assert_eq!(output.status.code(), Some(0), "{script}: {output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        stdout,
        "{script}"
    );
    assert_eq!(output.capture.stderr, b"", "{script}");
    Ok(())
}

#[test]
fn replace_rewrites_the_files_after_in_and_reports_each() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("code.rs", b"let old_name = old_name + 1;\n")?;
    fixture.create_file("notes.txt", b"old_name\n")?;
    assert_prints(
        &fixture,
        "replace old_name new_name in \"*.rs\" | map replacements",
        "{\"replacements\":2}\n",
    )?;
    assert_eq!(
        fixture.read_file("code.rs")?,
        b"let new_name = new_name + 1;\n"
    );
    assert_eq!(fixture.read_file("notes.txt")?, b"old_name\n");
    fixture.close()
}

#[test]
fn a_dry_run_reports_without_writing() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("notes.txt", b"colour colour\n")?;
    assert_prints(
        &fixture,
        "replace colour color in notes.txt --dry-run | map replacements",
        "{\"replacements\":2}\n",
    )?;
    assert_eq!(fixture.read_file("notes.txt")?, b"colour colour\n");
    fixture.close()
}

#[test]
fn files_must_follow_in() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "replace a b notes.txt")?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.capture.stderr).contains("replace: the files follow `in`"),
        "{output:?}"
    );
    fixture.close()
}
