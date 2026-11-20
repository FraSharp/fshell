//! Builtins reject operands they cannot honour with a failing status,
//! instead of panicking, wrapping a value or reporting success.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use std::io;

fn native(program: &str) -> io::Result<(ShellFixture, ProcessOutput)> {
    let fixture = ShellFixture::new()?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native", "-c", program])
        .run()
        .expect("native command");
    Ok((fixture, output))
}

/// With no `sleep` utility to hand them to, the builtin rejects them as a
/// usage error.
#[test]
fn sleep_rejects_durations_it_cannot_wait() -> io::Result<()> {
    for duration in ["-1", "nan", "1e400", "99999999999999999999"] {
        let program = format!("export PATH=/nonexistent; sleep {duration}");
        let (fixture, output) = native(&program)?;
        assert_eq!(output.status.code(), Some(2), "{program}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.capture.stderr)
                .contains(&format!("sleep: invalid value `{duration}` for DURATION")),
            "{program}: {output:?}"
        );
        fixture.close()?;
    }
    Ok(())
}

/// Commands that run another or serve files reject a malformed invocation
/// before doing anything.
#[test]
fn runners_reject_invocations_outside_their_signature() -> io::Result<()> {
    for (program, message) in [
        (
            "serve 70000",
            "serve: invalid value `70000` for PORT: expected a port from 0 to 65535",
        ),
        (
            "serve --bind",
            "serve: option `--bind` requires a value (ADDRESS)",
        ),
        ("command", "command: missing operand COMMAND"),
        ("command -v ls", "command: unknown option `-v`"),
        ("exec -l ls", "exec: unknown option `-l`"),
    ] {
        let (fixture, output) = native(program)?;
        assert_eq!(output.status.code(), Some(2), "{program}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.capture.stderr).contains(message),
            "{program}: {output:?}"
        );
        fixture.close()?;
    }
    Ok(())
}

#[test]
fn type_resolves_a_name_the_way_dispatch_does() -> io::Result<()> {
    let (fixture, output) = native(
        "alias g=\"git status\"\nfn mine() { echo }\n\
         type mine serve z g filter nonexistent_command_xyzzy | map type | @json",
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        [
            "user-function",
            "builtin",
            "builtin",
            "alias",
            "keyword",
            "not-found"
        ]
        .map(|kind| format!("{{\"type\":\"{kind}\"}}\n"))
        .concat()
    );
    fixture.close()
}

/// Arguments outside a command's signature are usage errors that name the
/// argument, whichever subcommand they belong to.
#[test]
fn session_commands_reject_arguments_outside_their_signature() -> io::Result<()> {
    for (program, message) in [
        (
            "history --limit -1",
            "history: invalid value `-1` for --limit: expected a non-negative integer",
        ),
        ("profile report", "profile: unknown subcommand `report`"),
        ("theme diff nord", "theme diff: missing operand OTHER"),
        (
            "prompt add clock",
            "prompt add: invalid value `clock` for TYPE",
        ),
        (
            "prompt add time middle",
            "prompt add: invalid value `middle` for SIDE",
        ),
        (
            "session rename work",
            "session rename: missing operand NAME",
        ),
    ] {
        let (fixture, output) = native(program)?;
        assert_eq!(output.status.code(), Some(2), "{program}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.capture.stderr).contains(message),
            "{program}: {output:?}"
        );
        fixture.close()?;
    }
    Ok(())
}

/// `out` emits a result the interactive session kept; a shell that kept none,
/// or two ways of choosing one, is a failure rather than empty output.
#[test]
fn out_refuses_what_it_cannot_emit() -> io::Result<()> {
    let not_kept = |which: &str| {
        format!(
            "<command-line>:1:1: error[FSH-BLT-005]: out: this session has not kept {which}\n  \
             help: the interactive shell keeps the results it shows; `out --list` lists them\n"
        )
    };
    for (program, status, stderr) in [
        ("out", 1, not_kept("a result")),
        ("out 9", 1, not_kept("result 9")),
        (
            "out 1 --back 2",
            2,
            "<command-line>:1:1: error[FSH-BLT-002]: out: NUMBER, `--back`, `--id` and \
             `--list` each choose what to emit; give one\n"
                .to_string(),
        ),
    ] {
        let (fixture, output) = native(program)?;
        assert_eq!(output.status.code(), Some(status), "{program}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stderr),
            stderr,
            "{program}"
        );
        assert!(output.capture.stdout.is_empty(), "{program}: {output:?}");
        fixture.close()?;
    }
    Ok(())
}
