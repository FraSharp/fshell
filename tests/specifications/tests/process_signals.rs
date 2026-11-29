//! `kill`: every operand is attempted, a failed delivery fails the command,
//! a PID outside the system's range is refused before any signal is sent,
//! and signalling a job keeps it unless the signal can end it. A background
//! job that cannot be given a process of its own fails the statement.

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
fn kill_names_a_bad_signal_or_a_missing_target_once() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (engine, source, status, stderr) in [
        (
            "--native",
            "kill -FROB $$",
            2,
            "<command-line>:1:1: error[FSH-BLT-002]: kill: invalid signal `FROB`\n  \
             help: run `kill --help` for usage\n",
        ),
        (
            "--native",
            "kill -TERM nosuch",
            1,
            "<command-line>:1:1: error[FSH-BLT-005]: kill: no such process or job `nosuch`\n",
        ),
        (
            "--posix",
            "kill -FROB $$",
            1,
            "kill: invalid signal `FROB`\n",
        ),
        (
            "--posix",
            "kill -TERM nosuch",
            1,
            "kill: no such process or job `nosuch`\n",
        ),
    ] {
        let output = fixture
            .command(shell_executable()?)
            .args(["--no-color", "--no-dym", engine, "-c", source])
            .run()
            .expect("kill");
        assert_eq!(
            output.status.code(),
            Some(status),
            "{engine} {source}: {output:?}"
        );
        assert_eq!(output.capture.stdout, b"", "{engine} {source}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stderr),
            stderr,
            "{engine} {source}: {output:?}"
        );
    }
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

/// A command that stops itself becomes a stopped job without needing a terminal.
const STOPS_THEN_EXITS_3: &str = "/bin/sh -c 'kill -STOP $$; exit 3'";

#[test]
fn a_stopped_foreground_job_reports_the_stopping_signal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(format!(
            "{STOPS_THEN_EXITS_3}\nkill -l $?\njobs\nkill -9 %1"
        ))
        .run()
        .expect("stopped job");
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    assert!(stdout.lines().any(|line| line == "STOP"), "{output:?}");
    assert!(stdout.contains("Suspended"), "{output:?}");
    fixture.close()
}

#[test]
fn waiting_for_a_job_resumed_in_the_background_reports_its_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(format!(
            "{STOPS_THEN_EXITS_3}\nbg %1\nwait %1\necho \"waited=$?\"\njobs\necho listed"
        ))
        .run()
        .expect("wait for a resumed job");
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    assert!(stdout.ends_with("waited=3\nlisted\n"), "{output:?}");
    fixture.close()
}

#[test]
fn waiting_for_every_job_includes_one_resumed_in_the_background() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(format!("{STOPS_THEN_EXITS_3}\nbg\nwait\necho done"))
        .run()
        .expect("wait for every job");
    assert!(
        String::from_utf8_lossy(&output.capture.stdout).ends_with("done\n"),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_stopped_background_job_is_listed_as_stopped_and_resumes() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(
            "/bin/sh -c 'sleep 1; exit 4' &\nkill -STOP %1\n/bin/sleep 0.2\njobs\nbg %1\nwait %1\necho \"waited=$?\"",
        )
        .run()
        .expect("stopped background job");
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    assert!(stdout.contains("Suspended"), "{output:?}");
    assert!(stdout.ends_with("waited=4\n"), "{output:?}");
    fixture.close()
}

#[test]
fn killing_a_stopped_job_reports_the_signal_to_wait() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("/bin/sleep 5 &\nkill -STOP %1\n/bin/sleep 0.2\nkill %1\nwait %1\nkill -l $?")
        .run()
        .expect("kill a stopped job");
    assert_eq!(output.capture.stdout, b"TERM\n", "{output:?}");
    fixture.close()
}

#[test]
fn resuming_a_job_in_the_foreground_reports_how_it_ended() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(format!(
            "{STOPS_THEN_EXITS_3}\nfg %1\necho \"fg=$?\"\njobs\necho listed"
        ))
        .run()
        .expect("fg of a stopped job");
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    assert!(stdout.ends_with("fg=3\nlisted\n"), "{output:?}");
    fixture.close()
}

#[test]
fn a_stopped_pipeline_is_one_job_with_its_last_stages_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // `kill -STOP 0` stops the pipeline's whole process group, once the second
    // stage — in the group before it runs anything — has said it is running.
    // The second stage forks nothing after that: a stage stopped while it
    // forks never reports the stop (Linux dash forks with vfork), so the job
    // would never be suspended.
    let output = command(&fixture)?
        .arg(
            "/bin/sh -c 'while [ ! -e started ]; do :; done; kill -STOP 0; exit 3' | /bin/sh -c ': > started; read -r line; exit 5'\njobs\nbg\nwait %1\necho \"waited=$?\"",
        )
        .run()
        .expect("stopped pipeline");
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    assert_eq!(stdout.matches("Suspended").count(), 2, "{output:?}");
    assert!(stdout.ends_with("waited=5\n"), "{output:?}");
    fixture.close()
}

#[test]
fn a_background_job_that_cannot_start_fails_the_statement() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // A job's child reads its handoff from the cache directory, so a cache
    // directory that cannot exist stops the job before it has a process.
    let blocker = fixture.create_file("blocker", b"")?;
    let output = command(&fixture)?
        .env("FSH_CACHE_DIR", blocker.join("child"))
        .arg("echo hi & wait")
        .run()
        .expect("a background job that cannot start");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        output.capture.stderr,
        b"<command-line>:1:1: error[FSH-RT-004]: child shell: Failed to create cache dir: Not a directory (os error 20)\n",
        "{output:?}"
    );
    fixture.close()
}
