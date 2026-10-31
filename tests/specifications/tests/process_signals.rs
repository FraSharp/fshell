//! `kill`: every operand is attempted, a failed delivery fails the command,
//! a PID outside the system's range is refused before any signal is sent,
//! and signalling a job keeps it unless the signal can end it.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessCommand;
use std::io;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native", "-c"]))
}

#[test]
fn a_signal_that_cannot_be_delivered_fails_kill() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("kill 999999")
        .run()
        .expect("kill of a missing process");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.capture.stderr).contains("(999999)"),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_pid_beyond_the_system_range_is_refused_not_truncated() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // Truncated to 32 bits this would name the absent PID 999999.
    let output = command(&fixture)?
        .arg("kill 4295967295")
        .run()
        .expect("kill of an oversized PID");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.capture.stderr)
            .contains("arguments must be process or job IDs"),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn kill_list_names_a_signal_number_or_exit_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("kill -l 15; kill -l 137")
        .run()
        .expect("kill -l");
    assert_eq!(output.capture.stdout, b"TERM\nKILL\n", "{output:?}");
    fixture.close()
}

#[test]
fn probing_a_job_keeps_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("/bin/sleep 5 &\nkill -0 %1\necho \"probe=$?\"\njobs\nkill %1\necho \"term=$?\"")
        .run()
        .expect("job signals");
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    assert!(stdout.starts_with("probe=0\n"), "{output:?}");
    assert!(stdout.contains("/bin/sleep 5"), "{output:?}");
    assert!(stdout.ends_with("term=0\n"), "{output:?}");
    fixture.close()
}

#[test]
fn wait_does_not_wait_for_a_disowned_job() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let shell = shell_executable()?;
    for engine in ["--native", "--posix"] {
        // The shell writes to a file, so only its own run is timed: the
        // disowned job may outlive it.
        let launcher = format!(
            "'{}' --no-color {engine} -c '/bin/sleep 5 & disown; wait; echo done' > out.txt 2> err.txt",
            shell.display()
        );
        let started = std::time::Instant::now();
        let output = fixture
            .command("/bin/sh")
            .args(["-c", &launcher])
            .run()
            .expect("wait after disown");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "{engine}: waited for the disowned job: {output:?}"
        );
        let stdout = String::from_utf8_lossy(&fixture.read_file("out.txt")?).into_owned();
        let stderr = String::from_utf8_lossy(&fixture.read_file("err.txt")?).into_owned();
        assert_eq!(stdout, "done\n", "{engine}: {stderr}");
    }
    fixture.close()
}
