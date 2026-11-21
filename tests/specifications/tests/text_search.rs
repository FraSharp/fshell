//! `grep` over files and standard input, as the POSIX utility's options
//! define it: matching modes, context, counts and statuses that tell no
//! match from an error. It reads its operands as files and never runs them.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use std::io;

const INPUT: &[u8] = b"before\nAlpha\nother\nalpha\nafter\n\nfinal";

fn run(fixture: &ShellFixture, script: &str) -> io::Result<ProcessOutput> {
    fixture
        .command(shell_executable()?)
        .args(["--native", "--no-color", "-c", script])
        .run()
        .map_err(io::Error::other)
}

#[test]
fn each_mode_selects_the_lines_the_utility_does() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("input", INPUT)?;
    for (flags, stdout) in [
        ("", "alpha\n"),
        ("-n", "4:alpha\n"),
        ("-c", "1\n"),
        ("-q", ""),
        ("-i", "Alpha\nalpha\n"),
        ("-v", "before\nAlpha\nother\nafter\n\nfinal\n"),
        ("-F", "alpha\n"),
        ("-w", "alpha\n"),
        ("-x", "alpha\n"),
        ("-C 1", "other\nalpha\nafter\n"),
        ("-m 1", "alpha\n"),
        ("-m 1 -A 1", "alpha\nafter\n"),
        ("-m 1 -C 1", "other\nalpha\nafter\n"),
        ("-i -m 1 -A 2", "Alpha\nother\nalpha\n"),
        ("-Hn", "input:4:alpha\n"),
    ] {
        let output = run(&fixture, &format!("grep {flags} alpha input"))?;
        assert_eq!(output.status.code(), Some(0), "{flags}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stdout),
            stdout,
            "{flags}"
        );
    }
    fixture.close()
}

#[test]
fn the_status_tells_a_match_from_none_and_from_an_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("input", b"alpha\n")?;
    for (script, status) in [
        ("grep alpha input", 0),
        ("grep absent input", 1),
        ("grep '[' input", 2),
        ("grep alpha missing", 2),
        ("grep --unknown alpha input", 2),
        ("command grep -E '[' /dev/null", 2),
        ("command sh -c 'exit 7'", 7),
    ] {
        let output = run(&fixture, script)?;
        assert_eq!(output.status.code(), Some(status), "{script}: {output:?}");
    }
    fixture.close()
}

#[test]
fn file_operands_are_read_never_run() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for policy in ["policy0", "policy4"] {
        let path = fixture.create_file(
            format!("{policy}/scaling_cur_freq"),
            b"#!/bin/sh\ntouch executed\n",
        )?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let output = run(&fixture, "grep touch policy*/scaling_cur_freq")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        "policy0/scaling_cur_freq:touch executed\npolicy4/scaling_cur_freq:touch executed\n"
    );
    assert!(!fixture.workspace().join("executed").exists());
    fixture.close()
}

#[test]
fn standard_input_is_read_to_its_end() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (flags, stdout) in [
        ("", "needle\nneedle at eof\n"),
        ("--stdin", "needle\nneedle at eof\n"),
        ("-c", "2\n"),
        ("--stdin -c", "2\n"),
        ("-q", ""),
    ] {
        let output = fixture
            .command(shell_executable()?)
            .args(["--native", "--no-color", "-c", &format!("grep {flags} needle")])
            .stdin(b"miss\nneedle\nneedle at eof".to_vec())
            .run()
            .map_err(io::Error::other)?;
        assert_eq!(output.status.code(), Some(0), "{flags}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stdout),
            stdout,
            "{flags}"
        );
    }
    fixture.close()
}

#[test]
fn a_long_line_from_a_pipe_stays_one_line() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let mut line = b"A".to_vec();
    line.extend(std::iter::repeat_n(b'x', 200_000));
    line.extend_from_slice(b"Z\n");
    fixture.create_file("long", &line)?;
    let output = run(&fixture, "/bin/cat long | grep '^Ax*Z$' | count")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"1\n");
    fixture.close()
}

#[test]
fn a_named_symlink_is_searched_and_a_recursive_one_is_not_followed() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("tree/value", b"alpha\n")?;
    let workspace = fixture.workspace();
    std::os::unix::fs::symlink(workspace.join("tree/value"), workspace.join("file-link"))?;
    std::os::unix::fs::symlink(workspace.join("tree"), workspace.join("directory-link"))?;
    for script in ["grep alpha file-link", "grep -r alpha directory-link"] {
        let output = run(&fixture, script)?;
        assert_eq!(output.status.code(), Some(0), "{script}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.capture.stdout).contains("alpha"),
            "{script}: {output:?}"
        );
    }
    fixture.close()
}
