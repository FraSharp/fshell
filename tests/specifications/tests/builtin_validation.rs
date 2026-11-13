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

fn assert_rejected(program: &str, message: &str) -> io::Result<()> {
    let (fixture, output) = native(program)?;
    assert_eq!(output.status.code(), Some(1), "{program}: {output:?}");
    assert!(
        String::from_utf8_lossy(&output.capture.stderr).contains(message),
        "{program}: {output:?}"
    );
    fixture.close()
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
                .contains(&format!("sleep: invalid value '{duration}' for DURATION")),
            "{program}: {output:?}"
        );
        fixture.close()?;
    }
    Ok(())
}

#[test]
fn serve_rejects_a_port_outside_the_tcp_range() -> io::Result<()> {
    assert_rejected("serve 70000", "serve: invalid port 70000")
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
