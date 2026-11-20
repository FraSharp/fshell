//! `help` answers for a command from its specification, the text the
//! command's own `--help` prints, and for anything else from its topics.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use std::io;

fn stdout(fixture: &ShellFixture, script: &str) -> io::Result<String> {
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--native", "-c", script])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(0), "{script}: {output:?}");
    assert_eq!(output.capture.stderr, b"", "{script}");
    Ok(String::from_utf8_lossy(&output.capture.stdout).into_owned())
}

#[test]
fn help_for_a_command_is_its_own_help() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for name in ["bind", "read", "hash"] {
        let own = stdout(&fixture, &format!("{name} --help"))?;
        assert!(own.starts_with(&format!("{name} - ")), "{own}");
        assert_eq!(stdout(&fixture, &format!("help {name}"))?, own, "{name}");
    }
    fixture.close()
}

#[test]
fn piped_help_for_a_command_is_a_record_of_its_specification() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_eq!(
        stdout(&fixture, "help read | map name category syntax")?,
        "{\"name\":\"read\",\"category\":\"builtin\",\"syntax\":\"read [OPTION]... [NAME]...\"}\n"
    );
    fixture.close()
}

#[test]
fn a_stage_is_answered_from_its_topic() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert!(stdout(&fixture, "help filter")?.starts_with("filter — "));
    fixture.close()
}
