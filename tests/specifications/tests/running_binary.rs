//! `self` names the running `fsh`: its path, process id and version, or
//! one record of everything about it; `self exec` replaces the shell with a
//! new run of the same binary.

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

fn stdout(fixture: &ShellFixture, script: &str) -> io::Result<String> {
    let output = run(fixture, script)?;
    assert_eq!(output.status.code(), Some(0), "{script}: {output:?}");
    assert_eq!(output.capture.stderr, b"", "{script}");
    Ok(String::from_utf8_lossy(&output.capture.stdout).into_owned())
}

#[test]
fn self_is_the_running_binarys_path() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let exe = std::fs::canonicalize(shell_executable()?)?;
    let expected = format!("{}\n", exe.display());
    assert_eq!(stdout(&fixture, "self")?, expected);
    assert_eq!(stdout(&fixture, "self --exe")?, expected);
    assert_eq!(
        stdout(&fixture, "self --info | map exe")?,
        format!("{{\"exe\":\"{}\"}}\n", exe.display())
    );
    fixture.close()
}

#[test]
fn pid_is_the_shells_own_and_version_names_the_package() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let lines = stdout(&fixture, "self --pid; echo $$")?;
    let (pid, shell) = lines.trim_end().split_once('\n').unwrap_or_default();
    assert!(pid.parse::<u32>().is_ok(), "{lines}");
    assert_eq!(pid, shell);
    let version = stdout(&fixture, "self --version")?;
    assert!(
        version.starts_with(&format!("{} ", fshell_engine::exe::version())),
        "{version}"
    );
    fixture.close()
}

#[test]
fn exec_replaces_the_shell_with_a_new_run() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_eq!(
        stdout(&fixture, "self exec -c 'echo replaced'; echo never")?,
        "replaced\n"
    );
    fixture.close()
}

#[test]
fn one_selector_at_a_time() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "self --pid --info")?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        "<command-line>:1:1: error[FSH-BLT-002]: self: `--exe`, `--pid`, `--version` and `--info` each choose what to emit; give one\n"
    );
    fixture.close()
}
