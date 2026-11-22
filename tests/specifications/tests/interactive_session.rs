//! The interactive shell on a terminal: it prompts, runs what is typed, keeps
//! asking for the rest of an unfinished command, recalls history, discards a
//! line on Ctrl-C and leaves on Ctrl-D or `exit`.
//!
//! The shell is the real `fsh` with no command, started on a pty inside a
//! fixture. The prompt names the fixture user and working directory, both known
//! to the specification, so screens are compared whole where the output is
//! stable. The line editor redraws its own region for a multi-line command, so
//! those specifications match the rows that carry the typed text and the output.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::terminal::{Key, Terminal, visible_text};
use std::io;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);
const ROWS: u16 = 40;
const COLUMNS: u16 = 200;

fn prompt(fixture: &ShellFixture) -> String {
    format!("fshell-specification {} >", fixture.workspace().display())
}

/// Start the shell and wait for the first prompt.
fn start(fixture: &ShellFixture) -> io::Result<Terminal> {
    let terminal = fixture
        .terminal(shell_executable()?)
        .size(ROWS, COLUMNS)
        .spawn()?;
    wait_for_screen(&terminal, &format!("\n{}", prompt(fixture)))?;
    Ok(terminal)
}

fn wait_for_screen(terminal: &Terminal, expected: &str) -> io::Result<()> {
    terminal
        .wait_for(|screen| visible_text(screen) == expected, TIMEOUT)
        .map_err(|error| io::Error::new(error.kind(), format!("expected:\n{expected}\n{error}")))
}

fn wait_for_screen_ending(terminal: &Terminal, suffix: &str) -> io::Result<()> {
    terminal
        .wait_for(|screen| visible_text(screen).ends_with(suffix), TIMEOUT)
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("expected a screen ending:\n{suffix}\n{error}"),
            )
        })
}

fn rows(terminal: &Terminal) -> Vec<String> {
    terminal.screen_text().lines().map(str::to_owned).collect()
}

#[test]
fn the_first_start_goes_straight_to_the_prompt() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .size(ROWS, COLUMNS)
        .spawn()?;
    wait_for_screen(&terminal, &format!("\n{}", prompt(&fixture)))?;
    fixture.close()
}

#[test]
fn the_prompt_names_the_user_and_the_working_directory() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    assert_eq!(terminal.screen_text(), format!("\n{}", prompt(&fixture)));
    fixture.close()
}

#[test]
fn a_line_is_run_when_entered_and_the_next_prompt_follows_its_output() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);
    terminal.send_line("echo hi")?;
    wait_for_screen(&terminal, &format!("\n{prompt} echo hi\nhi\n{prompt}"))?;
    fixture.close()
}

#[test]
fn an_unknown_record_field_is_reported_before_the_line_is_entered() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    terminal.send_text("ls | map name | sort siz")?;
    terminal.wait_for_text("siz", TIMEOUT)?;
    terminal.send_text("e")?;
    terminal.wait_for_text("has a field `size`", TIMEOUT)?;
    fixture.close()
}

#[test]
fn an_unfinished_loop_keeps_asking_for_lines_until_done() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);
    terminal.send_line("for i in 1 2 3")?;
    terminal.wait_for_text("2│", TIMEOUT)?;
    assert!(
        rows(&terminal)
            .iter()
            .any(|row| row.contains("1│ for i in 1 2 3"))
    );
    terminal.send_line("do echo n$i")?;
    terminal.wait_for_text("3│", TIMEOUT)?;
    assert!(
        rows(&terminal)
            .iter()
            .any(|row| row.contains("2│ do echo n$i"))
    );
    assert!(!terminal.screen_text().contains("n1"));
    terminal.send_line("done")?;
    wait_for_screen_ending(&terminal, &format!("n1\nn2\nn3\n{prompt}"))?;
    fixture.close()
}

#[test]
fn up_recalls_the_previous_line_and_enter_runs_it_again() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);
    terminal.send_line("echo again")?;
    wait_for_screen(
        &terminal,
        &format!("\n{prompt} echo again\nagain\n{prompt}"),
    )?;
    terminal.press(Key::Up)?;
    wait_for_screen(
        &terminal,
        &format!("\n{prompt} echo again\nagain\n{prompt} echo again"),
    )?;
    terminal.press(Key::Enter)?;
    wait_for_screen(
        &terminal,
        &format!("\n{prompt} echo again\nagain\n{prompt} echo again\nagain\n{prompt}"),
    )?;
    fixture.close()
}

#[test]
fn ctrl_c_discards_a_partly_typed_line_and_the_shell_keeps_running() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);
    terminal.send_text("echo discarded")?;
    terminal.wait_for_text("echo discarded", TIMEOUT)?;
    terminal.press(Key::CtrlC)?;
    terminal.send_line("echo alive")?;
    wait_for_screen_ending(&terminal, &format!("\nalive\n{prompt}"))?;
    assert!(rows(&terminal).iter().all(|row| row != "discarded"));
    assert!(!terminal.screen_text().contains("echo discardedecho alive"));
    fixture.close()
}

#[test]
fn ctrl_d_on_an_empty_line_exits_with_status_zero() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    terminal.press(Key::CtrlD)?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    fixture.close()
}

#[test]
fn exit_leaves_with_the_status_it_was_given() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    terminal.send_line("exit 3")?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (3, None));
    fixture.close()
}

/// A terminal obeys what it is sent, so `ls` shows a name's control characters
/// as text: neither the escape sequence in the name nor its newline takes
/// effect.
#[test]
fn ls_at_a_terminal_shows_control_characters_in_names_as_text() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("d/a\u{1b}[2Jb\nc", b"")?;
    let terminal = start(&fixture)?;
    terminal.send_line("ls d")?;
    terminal.wait_for_text("a\\u{1b}[2Jb\\nc", TIMEOUT)?;
    let raw = terminal.raw_output();
    assert!(
        !raw.windows(b"a\x1b[2Jb".len())
            .any(|window| window == b"a\x1b[2Jb"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    fixture.close()
}
