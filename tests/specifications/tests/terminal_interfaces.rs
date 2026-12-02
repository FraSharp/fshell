//! The fullscreen interfaces of `help`, `history` and `explore` open when the
//! shell is on a terminal and stay out of the way when it is not: a terminal
//! gets the interface and leaves it with the keyboard, anything else gets
//! plain text. `history` opens its explorer only in the interactive shell, and
//! strict mode asks about an unheld capability only where somebody can answer.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::terminal::Key;
use std::io;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn help_on_a_terminal_opens_the_browser_and_escape_leaves_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "--no-color", "-c", "help"])
        .spawn()?;
    terminal.wait_for_text("[Focus: Search]", TIMEOUT)?;
    terminal.press(Key::Escape)?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    fixture.close()
}

#[test]
fn help_without_a_terminal_prints_text_and_opens_no_interface() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--native", "--no-color", "-c", "help"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    assert!(!stdout.contains("[Focus:"), "{stdout}");
    assert!(!output.capture.stdout.contains(&0x1b), "{stdout}");
    fixture.close()
}

#[test]
fn history_at_the_prompt_opens_the_explorer_and_escape_returns_to_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "--no-color"])
        .size(40, 200)
        .spawn()?;
    terminal.wait_for_text(" > ", TIMEOUT)?;
    terminal.send_line("history")?;
    terminal.wait_for(|screen| screen.alternate_screen(), TIMEOUT)?;
    terminal.press(Key::Escape)?;
    terminal.wait_for(|screen| !screen.alternate_screen(), TIMEOUT)?;
    terminal.send_line("exit")?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    fixture.close()
}

#[test]
fn history_in_a_command_line_lists_entries_without_the_explorer_even_on_a_terminal()
-> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "--no-color", "-c", "history"])
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    assert!(!terminal.screen_text().contains("error"));
    fixture.close()
}

#[test]
fn history_without_a_terminal_lists_entries() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--native", "--no-color", "-c", "history"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(0));
    assert!(!output.capture.stdout.contains(&0x1b));
    fixture.close()
}

#[test]
fn explore_without_an_inspector_passes_the_pipeline_through_unchanged() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let run = |script: &str| {
        fixture
            .command(shell_executable()?)
            .args(["--native", "--no-color", "-c", script])
            .run()
            .map_err(io::Error::other)
    };

    let plain = run("let r = [{a: 1}, {a: 2}]; $r")?;
    let explored = run("let r = [{a: 1}, {a: 2}]; $r | explore")?;
    assert_eq!(
        (plain.status.code(), explored.status.code()),
        (Some(0), Some(0))
    );
    assert_eq!(plain.capture.stdout, b"{\"a\":1}\n{\"a\":2}\n");
    assert_eq!(explored.capture.stdout, plain.capture.stdout);
    assert_eq!(explored.capture.stderr, b"");

    // Redirected, the file holds what the pipeline writes without `explore`.
    for script in [
        "let r = [{a: 1}, {a: 2}]; $r > plain.json",
        "let r = [{a: 1}, {a: 2}]; $r | explore > explored.json",
    ] {
        let output = run(script)?;
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(output.capture.stdout, b"");
        assert_eq!(output.capture.stderr, b"");
    }
    assert_eq!(
        fixture.read_file("explored.json")?,
        fixture.read_file("plain.json")?
    );

    fixture.close()
}

#[test]
fn explore_on_a_terminal_opens_the_inspector_and_escape_leaves_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args([
            "--native",
            "--no-color",
            "-c",
            "let r = [{a: 1}, {a: 2}]; $r | explore",
        ])
        .size(40, 200)
        .spawn()?;
    terminal.wait_for(|screen| screen.alternate_screen(), TIMEOUT)?;
    terminal.press(Key::Escape)?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    fixture.close()
}

#[test]
fn strict_mode_asks_on_the_terminal_before_an_unheld_read_and_d_denies() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "--no-color", "--strict", "-c", "cat /etc/hosts"])
        .spawn()?;
    terminal.wait_for_text("[g] Grant once  [a] Grant always  [d] Deny", TIMEOUT)?;
    terminal.send_line("d")?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_ne!(status.exit_code(), 0);
    assert!(!terminal.screen_text().contains("localhost"));
    fixture.close()
}

/// "Grant always" holds the capability for the session and saves it, but a
/// `caps.json` that does not parse is never written over: the save is reported
/// by name, the file stays as it was, and the command still runs on the grant
/// the session holds.
#[test]
fn grant_always_reports_a_caps_file_it_will_not_overwrite() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let caps = fixture.config().join("caps.json");
    std::fs::write(&caps, "{")?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "--no-color", "--strict", "-c", "cat /etc/hosts"])
        .size(40, 240)
        .spawn()?;
    terminal.wait_for_text("[g] Grant once  [a] Grant always  [d] Deny", TIMEOUT)?;
    terminal.send_line("a")?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!(status.exit_code(), 0);
    let screen = terminal.screen_text();
    assert!(
        screen.contains(&format!(
            "error[FSH-CFG-001]: could not save the grant: {}: \
             invalid type: map, expected a sequence at line 1 column 0; nothing was saved",
            caps.display()
        )),
        "{screen}"
    );
    // The saved grant is what failed, so the session says only what it holds.
    assert!(
        screen.contains("Granted always for this session."),
        "{screen}"
    );
    assert!(
        screen.contains("localhost"),
        "the command did not run: {screen}"
    );
    assert_eq!(std::fs::read(&caps)?, b"{");
    fixture.close()
}

#[test]
fn strict_mode_refuses_an_unheld_read_without_asking_when_there_is_no_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--native", "--no-color", "--strict", "-c", "cat /etc/hosts"])
        .run()
        .map_err(io::Error::other)?;
    assert_ne!(output.status.code(), Some(0));
    assert!(output.capture.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.capture.stderr).contains("Grant once"));
    fixture.close()
}

fn dumb(fixture: &ShellFixture) -> io::Result<fshell_test_support::terminal::TerminalCommand> {
    Ok(fixture
        .terminal(shell_executable()?)
        .env("TERM", "dumb")
        .args(["--native", "--no-color"]))
}

fn has(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

#[test]
fn help_on_a_dumb_terminal_prints_text_instead_of_opening_the_browser() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = dumb(&fixture)?.args(["-c", "help"]).spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    assert!(!terminal.screen_text().contains("[Focus:"));
    let raw = terminal.raw_output();
    assert!(!has(&raw, b"\x1b[?1049h"));
    assert!(raw.len() > 200, "help printed nothing");
    fixture.close()
}

#[test]
fn select_on_a_dumb_terminal_takes_the_first_item_without_drawing_an_interface() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = dumb(&fixture)?.args(["-c", "select alpha beta"]).spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    assert_eq!(terminal.screen_text().trim(), "alpha");
    assert!(!has(&terminal.raw_output(), b"\x1b[?1049h"));
    fixture.close()
}

#[test]
fn the_shell_on_a_dumb_terminal_reads_plain_lines_and_leaves_on_ctrl_d() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = dumb(&fixture)?.spawn()?;
    terminal.wait_for_text(" > ", TIMEOUT)?;
    terminal.send_line("echo hi")?;
    terminal.wait_for(|screen| screen.contents().contains("\nhi\n"), TIMEOUT)?;
    terminal.press(Key::CtrlD)?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    let raw = terminal.raw_output();
    for escape in [&b"\x1b[?1049h"[..], b"\x1b[?2004h", b"\x1b[?1004h"] {
        assert!(!has(&raw, escape), "{}", String::from_utf8_lossy(escape));
    }
    fixture.close()
}

#[test]
fn the_shell_on_a_dumb_terminal_continues_an_unfinished_command_and_exits_with_its_status()
-> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = dumb(&fixture)?.spawn()?;
    terminal.wait_for_text(" > ", TIMEOUT)?;
    terminal.send_line("if true {")?;
    terminal.send_line("echo inside")?;
    terminal.send_line("}")?;
    terminal.wait_for(|screen| screen.contents().contains("\ninside\n"), TIMEOUT)?;
    terminal.send_line("exit 3")?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (3, None));
    fixture.close()
}
