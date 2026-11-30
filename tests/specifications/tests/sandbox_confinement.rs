//! Kernel-confined external commands keep the ordinary process contract:
//! exact streams, redirections and exit status. Shell workers (`bash`, `zsh`)
//! and `*.sh` scripts run confined under the default policy.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native", "-c"]))
}

/// Where the kernel has no sandbox the default policy runs commands
/// unconfined and says so once on stderr; that notice is not the command's.
fn command_stderr(output: &ProcessOutput) -> Vec<u8> {
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    stderr
        .lines()
        .filter(|line| !line.contains("kernel sandbox unavailable"))
        .map(|line| format!("{line}\n"))
        .collect::<String>()
        .into_bytes()
}

#[test]
fn a_confined_shell_worker_reports_its_own_status_and_streams() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(r#"bash -c 'printf out; printf err >&2; exit 7'; echo " rc=$?""#)
        .run()
        .expect("confined bash");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"out rc=7\n", "{output:?}");
    assert_eq!(command_stderr(&output), b"err\n", "{output:?}");
    fixture.close()
}

#[test]
fn a_failing_confined_shell_worker_fails_its_list() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(r#"bash -c 'exit 3' && echo wrong"#)
        .run()
        .expect("confined failure");
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    fixture.close()
}

#[test]
fn a_confined_script_reads_redirected_and_piped_input() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("input.txt", b"redirected\n")?;
    fixture.create_file(
        "echo.sh",
        b"#!/bin/sh\nread line\necho \"got:$line\"\nexit 4\n",
    )?;
    let script = fixture.workspace().join("echo.sh");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let output = command(&fixture)?
        .arg(r#"./echo.sh < input.txt; echo "rc=$?"; echo piped | ./echo.sh"#)
        .run()
        .expect("confined script");
    assert_eq!(
        output.capture.stdout, b"got:redirected\nrc=4\ngot:piped\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_captured_confined_command_yields_only_its_output() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(r#"let v = $(bash -c 'echo out; exit 2'); echo "[$v] $?""#)
        .run()
        .expect("captured confined command");
    assert_eq!(output.capture.stdout, b"[out] 2\n", "{output:?}");
    fixture.close()
}

#[test]
fn an_explicitly_denied_path_cannot_be_written() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let target = fixture.home().join("denied.txt");
    let program = format!(
        r#"sandbox --deny-path "{}" /bin/sh -c 'echo x > "{}"'; echo "rc=$?""#,
        fixture.home().display(),
        target.display()
    );
    let output = command(&fixture)?.arg(program).run().expect("denied write");
    // An explicit request never runs unconfined: without a kernel sandbox
    // the command is refused instead.
    assert!(!target.exists(), "{output:?}");
    assert_ne!(output.capture.stdout, b"rc=0\n", "{output:?}");
    fixture.close()
}

#[test]
fn sandbox_without_a_command_is_a_usage_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("sandbox --isolated")
        .run()
        .expect("bare sandbox");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    fixture.close()
}

/// `sandbox` has no prompt mode: the flag is refused before any command runs.
#[test]
fn the_sandbox_builtin_has_no_prompt_mode() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("sandbox --prompt /bin/true")
        .run()
        .expect("prompt flag");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        "<command-line>:1:1: error[FSH-BLT-002]: sandbox: unknown option `--prompt`\n  \
         help: usage: sandbox [OPTION]... COMMAND [ARG]...\n",
        "{output:?}"
    );
    fixture.close()
}

/// An explicit `sandbox` keeps the network open unless `--isolated` closes
/// it, as the configured policy does.
#[test]
fn an_explicit_sandbox_leaves_the_network_open_unless_isolated() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(r#"sandbox --monitor bash -c 'echo confined'"#)
        .run()
        .expect("monitored sandbox");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"confined\n", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&command_stderr(&output)),
        format!(
            "[fshell sandbox:monitor] cwd={} allow_write=[] deny_write=[] network=allow\n",
            fixture.workspace().canonicalize()?.display()
        )
    );
    fixture.close()
}

/// The POSIX engine launches through the same confinement as the native one,
/// so a shell worker it runs is confined too.
#[test]
fn the_posix_engine_confines_what_the_native_engine_confines() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg(r#"set sandbox_mode monitor; bash -c 'echo native'; sh { bash -c 'echo posix' }"#)
        .run()
        .expect("monitored workers");
    let monitored = format!(
        "[fshell sandbox:monitor] cwd={} allow_write=[] deny_write=[] network=allow\n",
        fixture.workspace().canonicalize()?.display()
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"native\nposix\n", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&command_stderr(&output)),
        monitored.repeat(2),
        "{output:?}"
    );
    fixture.close()
}

/// `sandbox_all` extends confinement from shell workers to every external
/// command.
#[test]
fn sandbox_all_confines_every_external_command() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("set sandbox_mode monitor; /bin/echo plain; setopt sandbox_all; /bin/echo confined")
        .run()
        .expect("sandbox_all");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"plain\nconfined\n", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&command_stderr(&output)),
        format!(
            "[fshell sandbox:monitor] cwd={} allow_write=[] deny_write=[] network=allow\n",
            fixture.workspace().canonicalize()?.display()
        ),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn sandbox_off_runs_a_command_unconfined() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("doomed.txt", b"x")?;
    let output = command(&fixture)?
        .arg("set sandbox_mode monitor; setopt sandbox_all; sandbox --off /bin/rm doomed.txt")
        .run()
        .expect("sandbox --off");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(command_stderr(&output), b"", "{output:?}");
    assert!(
        !fixture.workspace().join("doomed.txt").exists(),
        "{output:?}"
    );
    fixture.close()
}

/// The legacy `deny-all` spelling names `read-only-system`.
#[test]
fn the_legacy_deny_all_spelling_reaches_read_only_system() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("set sandbox_mode deny-all; echo $options.sandbox_mode")
        .run()
        .expect("deny-all");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"read-only-system\n", "{output:?}");
    assert_eq!(output.capture.stderr, b"", "{output:?}");
    fixture.close()
}

/// `prompt` is not a sandbox mode: setting it is a configuration error that
/// names the replacement, and nothing runs under a silently chosen mode.
#[test]
fn the_removed_prompt_sandbox_mode_is_a_configuration_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .arg("set sandbox_mode prompt")
        .run()
        .expect("prompt mode");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        "<command-line>:1:1: error[FSH-CFG-001]: sandbox_mode 'prompt' is not a sandbox mode\n  \
         help: Use read-only-system; a sandboxed command no longer asks before it runs.\n",
        "{output:?}"
    );
    fixture.close()
}
