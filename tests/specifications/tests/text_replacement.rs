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

/// A glob is expanded as the shell expands one: `**` is the only recursion,
/// and a glob without wildcards names one file, not every file of that name.
#[test]
fn globs_name_files_as_the_shell_expands_them() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for path in [
        "top.rs",
        "src/a.rs",
        "src/deep/b.rs",
        "src/.hidden/c.rs",
        "docs/a.rs",
    ] {
        fixture.create_file(path, b"old\n")?;
    }
    fixture.create_file("README.md", b"old\n")?;
    fixture.create_file("src/README.md", b"old\n")?;
    assert_prints(
        &fixture,
        "replace old new in \"src/**/*.rs\" README.md | map path",
        "{\"path\":\"src/a.rs\"}\n{\"path\":\"src/deep/b.rs\"}\n{\"path\":\"README.md\"}\n",
    )?;
    for (path, contents) in [
        ("src/a.rs", "new\n"),
        ("src/deep/b.rs", "new\n"),
        ("README.md", "new\n"),
        ("top.rs", "old\n"),
        ("src/.hidden/c.rs", "old\n"),
        ("docs/a.rs", "old\n"),
        ("src/README.md", "old\n"),
    ] {
        assert_eq!(fixture.read_file(path)?, contents.as_bytes(), "{path}");
    }
    fixture.close()
}

/// A named file that does not exist is an error, not a silent no-op.
#[test]
fn a_missing_file_is_an_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "replace a b in missing.txt")?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        "FSH-GEN-001\n\n  × replace: failed to read \"missing.txt\": No such file or directory (os error 2)\n\n",
        "{output:?}"
    );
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
