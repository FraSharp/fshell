//! Moving the working directory: `pushd` and `popd` walk a stack of
//! directories, and `z` returns to a directory `cd` visited.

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

/// The workspace as the shell reports it, with symbolic links resolved.
fn workspace(fixture: &ShellFixture) -> io::Result<String> {
    Ok(fixture.workspace().canonicalize()?.display().to_string())
}

#[test]
fn pushd_and_popd_print_the_stack_they_leave() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_directory("a")?;
    fixture.create_directory("b")?;
    let w = workspace(&fixture)?;

    let output = run(&fixture, "pushd a; pushd ../b; popd; popd; pwd")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        format!("{w}/a {w}\n{w}/b {w}/a {w}\n{w}/a {w}\n{w}\n{w}\n")
    );
    assert_eq!(output.capture.stderr, b"");
    fixture.close()
}

#[test]
fn z_returns_to_a_directory_cd_visited() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_directory("deep/target-dir")?;
    let w = workspace(&fixture)?;

    let output = run(&fixture, "cd deep/target-dir; cd /; z target; pwd")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        format!("{w}/deep/target-dir\n")
    );
    assert_eq!(output.capture.stderr, b"");
    fixture.close()
}
