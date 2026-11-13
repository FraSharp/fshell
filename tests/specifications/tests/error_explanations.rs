//! `explain` describes an error code, and lists every code as a stream of
//! records a pipeline can filter.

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

#[test]
fn a_code_is_explained_by_name() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "explain FSH-TYPE-001")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = String::from_utf8_lossy(&output.capture.stdout);
    assert!(text.contains("TypeError: FSH-TYPE-001"), "{text}");
    fixture.close()
}

#[test]
fn the_code_list_is_one_record_per_code() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        "explain --list | head -n 3 | count; \
         explain --list | filter code == \"FSH-TYPE-001\" | map name | @json",
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        "3\n{\"name\":\"TypeError\"}\n"
    );
    fixture.close()
}
