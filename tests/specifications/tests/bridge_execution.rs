//! External-process contracts at the executable boundary: exact byte streams,
//! status observations, typed resolution failures and inherited fixture state.
//!
//! Terminal handoff to a pipeline stage is observed on a pty.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::time::Duration;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn assert_output(output: &ProcessOutput, code: i32, stdout: &[u8], stderr: &[u8]) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(output.capture.stdout, stdout, "{output:?}");
    assert_eq!(output.capture.stderr, stderr, "{output:?}");
}

#[test]
fn external_process_preserves_exact_streams_and_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            r#"/bin/sh -c 'printf out; printf err >&2; exit 37'"#,
        ])
        .run()
        .expect("external execution");
    assert_output(&output, 37, b"out", b"err");
    fixture.close()
}

#[test]
fn external_binary_stream_retains_invalid_utf8_nul_and_carriage_returns() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", r#"/bin/sh -c 'printf "\377\000x\r\n"'"#])
        .run()
        .expect("binary external execution");
    assert_output(&output, 0, &[0xff, 0x00, b'x', b'\r', b'\n'], b"");
    fixture.close()
}

#[test]
fn unresolved_external_command_is_a_typed_shell_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "--error-format",
            "json",
            "-c",
            "definitely-not-a-bridge-spec-command",
        ])
        .run()
        .expect("resolution failure");
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    let error: serde_json::Value =
        serde_json::from_slice(&output.capture.stderr).expect("one structured diagnostic");
    assert_eq!(error["code"], "FSH-EXEC-001");
    assert_eq!(error["name"], "CommandNotFound");
    assert_eq!(
        error["message"],
        "definitely-not-a-bridge-spec-command: command not found"
    );
    fixture.close()
}

#[test]
fn external_pipeline_preserves_bytes_across_stages_without_loss() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            r#"/bin/sh -c 'i=0; while [ $i -lt 16384 ]; do printf "0123456789abcde\n"; i=$((i+1)); done' | /bin/cat"#,
        ])
        .run()
        .expect("external pipeline");
    // Inter-stage transport is newline-framed; emit complete records so the
    // expected stream is exact rather than dependent on final-line framing.
    let expected: Vec<u8> = b"0123456789abcde\n"
        .iter()
        .copied()
        .cycle()
        .take(256 * 1024)
        .collect();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, expected, "{output:?}");
    fixture.close()
}

#[test]
fn a_lone_string_value_reaches_an_external_command_as_one_line() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            r#"let s = "abc"; $s | /usr/bin/wc -c | /usr/bin/tr -d ' '"#,
        ])
        .run()
        .expect("string value through an external command");
    assert_output(&output, 0, b"4\n", b"");
    fixture.close()
}

#[test]
fn an_empty_string_value_reaches_an_external_command_as_a_blank_line() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            r#"let s = ""; $s | /usr/bin/wc -c | /usr/bin/tr -d ' '"#,
        ])
        .run()
        .expect("empty string value through an external command");
    assert_output(&output, 0, b"1\n", b"");
    fixture.close()
}

#[test]
fn binary_records_cross_an_external_boundary_unchanged() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let bytes = [0x00, 0x01, 0xff, b'A', b'\n', b'B'];
    fixture.create_file("binary.dat", &bytes)?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "cat binary.dat | /bin/sh -c '/bin/cat > copied.dat'",
        ])
        .run()
        .expect("binary value through an external command");
    assert_output(&output, 0, b"", b"");
    assert_eq!(fixture.read_file("copied.dat")?, bytes);
    fixture.close()
}

#[test]
fn every_failing_stage_reports_its_own_diagnostic() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "setopt pipefail; first_missing | second_missing | count",
        ])
        .run()
        .expect("two failing stages");
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    // Stages run concurrently, so only per-stream FIFO is guaranteed; the
    // order between the two stages' diagnostics is not.
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    assert!(stderr.contains("first_missing"), "missing first: {stderr}");
    assert!(
        stderr.contains("second_missing"),
        "missing second: {stderr}"
    );
    fixture.close()
}

#[test]
fn external_process_inherits_fixture_working_directory_and_environment() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            r#"/bin/pwd; /bin/sh -c 'printf %s "$HOME"'"#,
        ])
        .run()
        .expect("external fixture state");
    let mut expected = fixture.workspace().as_os_str().as_bytes().to_vec();
    expected.push(b'\n');
    expected.extend_from_slice(fixture.home().as_os_str().as_bytes());
    assert_output(&output, 0, &expected, b"");
    fixture.close()
}

#[test]
fn nonzero_exit_is_an_observation_without_a_diagnostic() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", r#"/bin/sh -c 'exit 3'"#])
        .run()
        .expect("nonzero external observation");
    assert_output(&output, 3, b"", b"");
    fixture.close()
}

/// Child launch must not race the shell's own threads. On macOS a child
/// forked while another thread runs a libSystem one-time initialiser is
/// killed before `exec`, which surfaced as status 137 or a silently empty
/// pipeline in a fraction of one-shot runs.
#[test]
fn repeated_one_shot_launches_never_lose_a_child() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for engine in ["--native", "--posix"] {
        for _ in 0..25 {
            let output = command(&fixture)?
                .args([engine, "-c", "seq 3 | tail -1"])
                .run()
                .expect("one-shot pipeline");
            assert_output(&output, 0, b"3\n", b"");
        }
    }
    fixture.close()
}

#[test]
fn posix_bare_command_resolves_with_the_shell_path_and_keeps_its_argv0() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            r#"mkdir bin; ln -s /bin/sh bin/alias-sh
PATH="$PWD/bin:$PATH" alias-sh -c 'printf "%s|" "$0"'
PATH="$PWD/bin:$PATH"; alias-sh -c 'printf "%s|" "$0"'
missing-spec-tool; printf '%s' "$?""#,
        ])
        .run()
        .expect("POSIX PATH resolution");
    assert_output(
        &output,
        0,
        b"alias-sh|alias-sh|127",
        b"missing-spec-tool: command not found\n",
    );
    fixture.close()
}

/// A stage of a pipeline is not the foreground process group's leader, yet it
/// can prompt on and read from the controlling terminal, and the pipeline is
/// neither suspended nor stalled by the handoff.
#[test]
fn a_piped_external_stage_reads_a_password_from_the_controlling_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let timeout = Duration::from_secs(10);
    let terminal = fixture
        .terminal(shell_executable()?)
        .args([
            "-c",
            r#"echo "$(sh -c 'printf substitution-ok')" | cat; sh -c 'printf "TTY_READY\n" >/dev/tty; sleep 0.2; IFS= read -r value </dev/tty; printf "TTY_GOT:%s\n" "$value" >/dev/tty' | cat"#,
        ])
        .spawn()?;
    terminal.wait_for_text("TTY_READY", timeout)?;
    terminal.send_line("test-secret")?;
    let status = terminal.wait_for_exit(timeout)?;
    assert_eq!(
        terminal.screen_text(),
        "substitution-ok\nTTY_READY\ntest-secret\nTTY_GOT:test-secret"
    );
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    fixture.close()
}
