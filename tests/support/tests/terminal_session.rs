//! A terminal session gives its child a controlling pty with exactly the
//! fixture's environment, answers terminal queries, and leaves nothing behind.

use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::terminal::Key;
use std::io;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

fn shell_script(script: &str) -> [&str; 2] {
    ["-c", script]
}

#[test]
fn the_child_sees_a_terminal_on_stdin_and_stdout() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script("test -t 0 && test -t 1 && echo tty"))
        .spawn()?;
    assert!(terminal.wait_for_exit(TIMEOUT)?.success());
    assert_eq!(terminal.screen_text(), "tty");
    fixture.close()
}

#[test]
fn a_cursor_position_request_is_answered_from_the_parsed_screen() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = "stty raw -echo; printf abc; printf '\\033[6n'; \
                  reply=$(dd bs=1 count=6 2>/dev/null); stty sane; \
                  printf '\\nreply=%s\\n' \"$(printf %s \"$reply\" | tr '\\033' E)\"";
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script(script))
        .spawn()?;
    assert!(terminal.wait_for_exit(TIMEOUT)?.success());
    assert_eq!(terminal.screen_text(), "abc\nreply=E[1;4R");
    fixture.close()
}

#[test]
fn a_request_split_across_reads_is_still_answered() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = "stty raw -echo; printf '\\033['; sleep 0.2; printf '6n'; \
                  reply=$(dd bs=1 count=6 2>/dev/null); stty sane; \
                  printf 'reply=%s\\n' \"$(printf %s \"$reply\" | tr '\\033' E)\"";
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script(script))
        .spawn()?;
    assert!(terminal.wait_for_exit(TIMEOUT)?.success());
    assert_eq!(terminal.screen_text(), "reply=E[1;1R");
    fixture.close()
}

#[test]
fn an_index_moves_the_cursor_down_a_row_and_keeps_its_column() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // Index, then one row up: the net position is the starting row, and the
    // second word lands in the column the first left the cursor in.
    let script = "printf 'top\\nabc\\033D\\033[1Adef\\n'";
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script(script))
        .spawn()?;
    assert!(terminal.wait_for_exit(TIMEOUT)?.success());
    assert_eq!(terminal.screen_text(), "top\nabcdef");
    fixture.close()
}

#[test]
fn ctrl_c_interrupts_a_running_sleep() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script("echo ready; sleep 60; echo finished"))
        .spawn()?;
    terminal.wait_for_text("ready", TIMEOUT)?;
    terminal.press(Key::CtrlC)?;
    assert!(!terminal.wait_for_exit(TIMEOUT)?.success());
    assert!(!terminal.screen_text().contains("finished"));
    fixture.close()
}

#[test]
fn input_reaches_the_child_and_its_echo_reaches_the_screen() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script("read word; echo \"got:$word\""))
        .spawn()?;
    terminal.send_line("hello")?;
    assert!(terminal.wait_for_exit(TIMEOUT)?.success());
    assert_eq!(terminal.screen_text(), "hello\ngot:hello");
    assert!(terminal.raw_output().ends_with(b"got:hello\r\n"));
    fixture.close()
}

#[test]
fn the_environment_is_the_fixtures_plus_nothing_ambient() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let mut expected: Vec<String> = String::from_utf8_lossy(
        &fixture
            .command("/usr/bin/env")
            .run()
            .map_err(io::Error::other)?
            .capture
            .stdout,
    )
    .lines()
    .map(str::to_owned)
    .collect();
    expected.sort();
    let terminal = fixture.terminal("/usr/bin/env").size(100, 400).spawn()?;
    assert!(terminal.wait_for_exit(TIMEOUT)?.success());
    let screen = terminal.screen_text();
    let mut observed: Vec<&str> = screen.lines().collect();
    observed.sort();
    assert_eq!(observed, expected);
    assert!(observed.contains(&"TERM=xterm-256color"));
    assert!(observed.contains(&"PATH=/usr/bin:/bin"));
    assert!(!observed.iter().any(|line| line.starts_with("CARGO_")));
    fixture.close()
}

#[test]
fn the_child_starts_in_the_fixture_workspace() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture.terminal("/bin/pwd").spawn()?;
    assert!(terminal.wait_for_exit(TIMEOUT)?.success());
    assert_eq!(
        terminal.screen_text(),
        fixture.workspace().to_string_lossy()
    );
    fixture.close()
}

#[test]
fn a_resize_changes_the_size_the_child_reports() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script("stty size; read line; stty size"))
        .size(10, 40)
        .spawn()?;
    terminal.wait_for_text("10 40", TIMEOUT)?;
    terminal.resize(20, 60)?;
    terminal.send_line("")?;
    assert!(terminal.wait_for_exit(TIMEOUT)?.success());
    assert!(terminal.screen_text().ends_with("20 60"));
    fixture.close()
}

#[test]
fn a_failed_wait_reports_the_screen() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script("echo visible; sleep 60"))
        .spawn()?;
    terminal.wait_for_text("visible", TIMEOUT)?;
    let error = terminal
        .wait_for(|_| false, Duration::from_millis(50))
        .expect_err("the condition never holds");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(error.to_string().ends_with("screen:\nvisible"), "{error}");
    fixture.close()
}

#[test]
fn dropping_a_session_kills_and_reaps_the_child() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal("/bin/sh")
        .args(shell_script("echo ready; sleep 60"))
        .spawn()?;
    terminal.wait_for_text("ready", TIMEOUT)?;
    let pid = terminal.process_id() as libc::pid_t;
    drop(terminal);
    // SAFETY: signal 0 only probes for the pid's existence.
    let probe = unsafe { libc::kill(pid, 0) };
    assert_eq!(probe, -1, "the child must have been reaped");
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    fixture.close()
}
