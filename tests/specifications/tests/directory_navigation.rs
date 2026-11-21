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

/// A visit keeps its record when the directory disappears — an unmounted volume
/// returns with its history — but `z` never offers or jumps to it, and reading
/// the database never rewrites it.
#[test]
fn z_ignores_a_visited_directory_that_no_longer_exists() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_directory("live")?;
    let w = workspace(&fixture)?;
    let now = unix_now()?;

    let visits = fixture.state().join("frecency.json");
    let seeded = format!(
        r#"{{"paths":{{"{w}/gone":{{"frequency":100.0,"last_visited":{now}}},"{w}/live":{{"frequency":1.0,"last_visited":{now}}}}}}}"#
    );
    std::fs::write(&visits, &seeded)?;

    let listed = run(&fixture, "z")?;
    assert_eq!(listed.status.code(), Some(0), "{listed:?}");
    assert_eq!(
        String::from_utf8_lossy(&listed.capture.stdout),
        format!("{{\"path\":\"{w}/live\",\"score\":4.0}}\n")
    );
    assert_eq!(listed.capture.stderr, b"");
    assert_eq!(
        std::fs::read_to_string(&visits)?,
        seeded,
        "listing a database must not rewrite it"
    );

    // The vanished visit outranks every live one on both frequency and recency,
    // so only its absence from disk keeps `z` from jumping there.
    let jumped = run(&fixture, "z gone")?;
    assert_eq!(jumped.status.code(), Some(1), "{jumped:?}");
    assert_eq!(jumped.capture.stdout, b"");
    assert_eq!(
        String::from_utf8_lossy(&jumped.capture.stderr),
        "<command-line>:1:1: error[FSH-GEN-001]: z: directory matching [\"gone\"] not found\n"
    );

    let stayed = run(&fixture, "z gone; pwd")?;
    assert_eq!(
        String::from_utf8_lossy(&stayed.capture.stdout),
        format!("{w}\n")
    );
    fixture.close()
}

fn unix_now() -> io::Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(io::Error::other)
}
