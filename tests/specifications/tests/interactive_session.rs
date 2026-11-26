//! The interactive shell on a terminal: it prompts, runs what is typed, keeps
//! asking for the rest of an unfinished command, recalls history, discards a
//! line on Ctrl-C and leaves on Ctrl-D or `exit`. A missing command is reported
//! like any other failure, with a correction offered or asked for, and a
//! listing keeps the form its records give it. The offer to edit a corrected
//! line is made only where the line editor reads the next line. A command that
//! needs the terminal cooked — a foreground child, a line read, the image
//! `exec` leaves behind — gets a cooked one while the session keeps the
//! terminal raw for the editor.
//!
//! The shell is the real `fsh` with no command, started on a pty inside a
//! fixture. The prompt names the fixture user and working directory, both known
//! to the specification, so screens are compared whole where the output is
//! stable. The line editor redraws its own region for a multi-line command, so
//! those specifications match the rows that carry the typed text and the output.

use fshell_specifications::{artifact, shell_executable};
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::terminal::{Key, Terminal, visible_text};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);
const ROWS: u16 = 40;
const COLUMNS: u16 = 200;

fn prompt(fixture: &ShellFixture) -> String {
    format!("fshell-specification {} >", fixture.workspace().display())
}

/// Keep these prompt-focused specifications free of the welcome banner; the
/// banner has its own specification module.
fn disable_welcome(fixture: &ShellFixture) -> io::Result<()> {
    std::fs::write(
        fixture.config().join("settings.toml"),
        "[options]\nwelcome = false\n",
    )
}

/// Start the shell and wait for the first prompt.
fn start(fixture: &ShellFixture) -> io::Result<Terminal> {
    disable_welcome(fixture)?;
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
    disable_welcome(&fixture)?;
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

/// A command word followed by a space shows the command's signature after the
/// typed line. The signature is a hint, not a completion: Right does not
/// insert it, Tab completes from what was typed, and an unknown word gets no
/// signature at all.
#[test]
fn a_typed_command_shows_its_signature_without_becoming_completable() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("one/a.txt", b"a")?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);
    let signature = format!("{prompt} ls   ·  [OPTION]... [DIRECTORY]...  ·  records");

    terminal.send_text("ls ")?;
    terminal.wait_for_text(&signature, TIMEOUT)?;

    // Right at the end of the line accepts a ghost hint; this one is not one.
    terminal.press(Key::Right)?;
    terminal.wait_for(|screen| visible_text(screen).contains(&signature), TIMEOUT)?;
    assert!(
        !terminal.screen_text().contains("ls [OPTION]..."),
        "{}",
        terminal.screen_text()
    );

    // Tab opens the completion from what was typed, never from the signature.
    terminal.press(Key::Tab)?;
    terminal.wait_for_text("one/", TIMEOUT)?;
    let typed = format!("{prompt} ls");
    assert_eq!(
        terminal
            .screen_text()
            .lines()
            .find(|row| row.starts_with(&prompt)),
        Some(typed.as_str()),
        "{}",
        terminal.screen_text()
    );
    terminal.press(Key::CtrlC)?;
    wait_for_screen_ending(&terminal, &prompt)?;

    terminal.send_text("ls -1 one")?;
    terminal.press(Key::Enter)?;
    terminal.wait_for_text("a.txt", TIMEOUT)?;
    assert!(
        !terminal.screen_text().contains("[OPTION]..."),
        "the signature is not part of the entered line:\n{}",
        terminal.screen_text()
    );

    terminal.send_text("nosuch ")?;
    terminal.press(Key::Right)?;
    let unknown = format!("{prompt} nosuch");
    terminal.wait_for(
        |screen| {
            visible_text(screen)
                .lines()
                .last()
                .is_some_and(|line| line == unknown.as_str())
        },
        TIMEOUT,
    )?;
    assert_eq!(
        rows(&terminal).last().map(String::as_str),
        Some(unknown.as_str())
    );
    fixture.close()
}

/// Keys typed while a command runs in the shell's own process stay the line
/// editor's: the shell never hands the terminal to a command that has no child,
/// so the driver echoes nothing and the prompt keeps the column it owns.
#[test]
fn keys_typed_while_a_builtin_runs_are_not_echoed_by_the_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);
    terminal.send_line("echo began; sleep 1")?;
    // The marker row is the command's own output, so the builtin is running:
    // its remaining second is the window the keys are typed in.
    terminal.wait_for(
        |screen| visible_text(screen).lines().any(|line| line == "began"),
        TIMEOUT,
    )?;
    terminal.send_text("echo typed")?;
    let typed = format!("{prompt} echo typed");
    // Settle on the row the keys and the prompt share, wherever the terminal
    // put them: the editor draws one, a cooked line driver draws the other.
    terminal.wait_for(
        |screen| {
            visible_text(screen)
                .lines()
                .any(|line| line.contains(&prompt) && line.contains("echo typed"))
        },
        TIMEOUT,
    )?;
    // The editor draws the keys after the prompt it owns. A cooked terminal
    // would have echoed them from column zero, ahead of that prompt.
    for row in rows(&terminal) {
        if row.contains(&prompt) {
            assert!(
                row.starts_with(&prompt),
                "{row:?} is not {typed:?}: {}",
                terminal.screen_text()
            );
        }
    }
    fixture.close()
}

/// A missing command at a terminal gets the same framed report every native
/// failure gets, through the same diagnostic sink.
#[test]
fn a_missing_command_draws_the_framed_report() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    terminal.send_line("definitely_missing")?;
    terminal.wait_for_text("definitely_missing: command not found", TIMEOUT)?;
    assert!(
        terminal.screen_text().contains(
            "error[FSH-EXEC-001]: definitely_missing: command not found\n  \
             ╭▸ <repl:1>:1:1\n  \
             │\n\
             1 │ definitely_missing\n  \
             ╰╴━━━━━━━━━━━━━━━━━━"
        ),
        "{}",
        terminal.screen_text()
    );
    fixture.close()
}

/// The trace file's records, one per completed span.
fn trace_spans(path: &std::path::Path) -> io::Result<Vec<serde_json::Value>> {
    std::fs::read_to_string(path)?
        .lines()
        .map(|line| serde_json::from_str(line).map_err(io::Error::other))
        .collect()
}

fn start_with_trace(fixture: &ShellFixture, trace: &std::path::Path) -> io::Result<Terminal> {
    disable_welcome(fixture)?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .size(ROWS, COLUMNS)
        .env("FSH_TRACE_FILE", trace)
        .spawn()?;
    wait_for_screen(&terminal, &format!("\n{}", prompt(fixture)))?;
    Ok(terminal)
}

/// Only a child that owns the terminal takes it from the line editor. A
/// command the shell runs in its own process leaves the terminal raw, so the
/// keys typed while it runs stay the line editor's; a child that inherits the
/// terminal takes a cooked one, which the trace records as
/// `terminal.handover`.
#[test]
fn only_a_child_that_owns_the_terminal_takes_it() -> io::Result<()> {
    let in_process = ShellFixture::new()?;
    let in_process_trace = in_process.root().join("trace.jsonl");
    let terminal = start_with_trace(&in_process, &in_process_trace)?;
    terminal.send_line("echo in-process")?;
    terminal.wait_for_text("in-process", TIMEOUT)?;
    terminal.send_line("exit")?;
    terminal.wait_for_exit(TIMEOUT)?;
    drop(terminal);
    let traced = trace_spans(&in_process_trace)?;
    assert!(!traced.is_empty(), "the session was not traced");
    assert!(
        traced
            .iter()
            .all(|span| span["name"] != "terminal.handover"),
        "a command that runs in process took the terminal: {traced:?}"
    );
    in_process.close()?;

    let external = ShellFixture::new()?;
    let executable = external.create_file("external-command", b"#!/bin/sh\necho external-ran\n")?;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))?;
    let external_trace = external.root().join("trace.jsonl");
    disable_welcome(&external)?;
    let terminal = external
        .terminal(shell_executable()?)
        .size(ROWS, COLUMNS)
        .env("FSH_TRACE_FILE", &external_trace)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", external.workspace().display()),
        )
        .spawn()?;
    wait_for_screen(&terminal, &format!("\n{}", prompt(&external)))?;
    terminal.send_line("external-command")?;
    terminal.wait_for_text("external-ran", TIMEOUT)?;
    terminal.send_line("exit")?;
    terminal.wait_for_exit(TIMEOUT)?;
    drop(terminal);
    let handovers: Vec<serde_json::Value> = trace_spans(&external_trace)?
        .iter()
        .filter(|span| span["name"] == "terminal.handover")
        .map(|span| span["outcome"].clone())
        .collect();
    assert_eq!(
        handovers,
        vec![serde_json::Value::String("ok".to_string())],
        "an external command did not take the terminal"
    );
    external.close()
}

/// Start the shell with the POSIX frontend and wait for the first prompt.
fn start_posix(fixture: &ShellFixture) -> io::Result<Terminal> {
    disable_welcome(fixture)?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--posix"])
        .size(ROWS, COLUMNS)
        .spawn()?;
    wait_for_screen(&terminal, &format!("\n{}", prompt(fixture)))?;
    Ok(terminal)
}

/// A child the shell runs in the foreground may open the terminal, whatever
/// its own standard input is wired to: the shell lends it a cooked one, so a
/// program that reads `/dev/tty` gets lines and echo rather than the line
/// editor's raw input. Both engines follow the same rule.
#[test]
fn an_external_child_whose_stdin_is_redirected_sees_a_cooked_terminal() -> io::Result<()> {
    let instrument = artifact("FSHELL_TEST_TTY_MODE")?;
    for (posix, label) in [(false, "native"), (true, "posix")] {
        let fixture = ShellFixture::new()?;
        let terminal = if posix {
            start_posix(&fixture)?
        } else {
            start(&fixture)?
        };
        terminal.send_line(&format!("{} < /dev/null", instrument.display()))?;
        terminal
            .wait_for_text("tty icanon=1 echo=1", TIMEOUT)
            .map_err(|error| io::Error::new(error.kind(), format!("{label} engine: {error}")))?;
        fixture.close()?;
    }
    Ok(())
}

/// `exec` replaces the process image while the shell owns the terminal, so the
/// replacement must start with a cooked one: a program saves the termios it
/// finds as its own restore baseline, and a raw baseline would leave the host
/// terminal echo-less after it exits. Both engines follow the same rule.
#[test]
fn exec_hands_the_replacement_a_cooked_terminal() -> io::Result<()> {
    let instrument = artifact("FSHELL_TEST_TTY_MODE")?;
    for (posix, label) in [(false, "native"), (true, "posix")] {
        let fixture = ShellFixture::new()?;
        let terminal = if posix {
            start_posix(&fixture)?
        } else {
            start(&fixture)?
        };
        // The POSIX engine execs a command with its own redirections; the
        // native engine runs a redirected `exec` as a stage and takes the
        // unredirected one as the image replacement.
        terminal.send_line(&format!(
            "exec {}{}",
            instrument.display(),
            if posix { " < /dev/null" } else { "" }
        ))?;
        terminal
            .wait_for_text("tty icanon=1 echo=1", TIMEOUT)
            .map_err(|error| io::Error::new(error.kind(), format!("{label} engine: {error}")))?;
        let status = terminal.wait_for_exit(TIMEOUT)?;
        assert_eq!(
            (status.exit_code(), status.signal()),
            (0, None),
            "{label} engine: {}",
            terminal.screen_text()
        );
        fixture.close()?;
    }
    Ok(())
}

/// `read -s` decodes the keys itself, so it takes raw input for its own
/// reading and gives the session's raw terminal back afterwards: the line
/// editor still owns the keys typed while the next command runs.
#[test]
fn read_silent_gives_the_terminal_back_to_the_editor() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);
    terminal.send_line("echo ready; read -s token; echo began; sleep 1")?;
    // The marker row is the command's own output: it has started, and the
    // keys typed from here belong to the read.
    terminal.wait_for(
        |screen| visible_text(screen).lines().any(|line| line == "ready"),
        TIMEOUT,
    )?;
    terminal.send_text("secret")?;
    terminal.press(Key::Enter)?;
    terminal.wait_for(
        |screen| visible_text(screen).lines().any(|line| line == "began"),
        TIMEOUT,
    )?;
    terminal.send_text("echo typed")?;
    let typed = format!("{prompt} echo typed");
    terminal.wait_for(
        |screen| {
            visible_text(screen)
                .lines()
                .any(|line| line.contains(&prompt) && line.contains("echo typed"))
        },
        TIMEOUT,
    )?;
    for row in rows(&terminal) {
        if row.contains(&prompt) {
            assert!(
                row.starts_with(&prompt),
                "{row:?} is not {typed:?}: {}",
                terminal.screen_text()
            );
        }
    }
    assert_eq!(
        terminal.screen_text().matches("secret").count(),
        0,
        "read -s echoed the typed text: {}",
        terminal.screen_text()
    );
    fixture.close()
}

/// A line read at the prompt is read with the terminal's own discipline: the
/// keys echo and Enter ends the line, even though the session holds the
/// terminal raw for the line editor.
#[test]
fn read_at_the_prompt_echoes_the_typed_line_and_returns_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    // The prompt is built from a variable so the line the editor echoes does
    // not itself contain the text the read's prompt will draw.
    terminal.send_line("p=PROMPT")?;
    terminal.send_line("read -p \"$p> \" name; echo \"got:$name\"")?;
    terminal.wait_for_text("PROMPT> ", TIMEOUT)?;
    terminal.send_text("hello")?;
    // A cooked terminal echoes the keys itself; a raw one leaves them unseen.
    terminal.wait_for_text("PROMPT> hello", TIMEOUT)?;
    terminal.press(Key::Enter)?;
    terminal.wait_for_text("got:hello", TIMEOUT)?;
    fixture.close()
}

/// A suggestion adds its help to the same report, and the deferred form offers
/// the edit that corrects the line.
#[test]
fn a_suggested_command_keeps_the_frame_and_offers_an_edit() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    std::fs::write(
        fixture.config().join("init.fsh"),
        "alias ll = echo corrected\n",
    )?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);
    terminal.send_line("llll one")?;
    terminal.wait_for_text("did you mean `ll`?", TIMEOUT)?;
    assert!(
        terminal.screen_text().contains(
            "error[FSH-EXEC-001]: llll: command not found\n  \
             ╭▸ <repl:1>:1:1\n  \
             │\n\
             1 │ llll one\n  \
             │ ━━━━━━━━\n  \
             │\n  \
             ╰ help: did you mean `ll`?\n\
             press `e` to edit `ll one`"
        ),
        "{}",
        terminal.screen_text()
    );
    terminal.wait_for_text("[!] 127", TIMEOUT)?;
    assert_eq!(
        terminal.screen_text().matches("command not found").count(),
        1,
        "{}",
        terminal.screen_text()
    );
    terminal.send_line("e")?;
    terminal.wait_for_text(&format!("{prompt} ll one"), TIMEOUT)?;
    terminal.press(Key::Enter)?;
    terminal.wait_for_text("corrected one", TIMEOUT)?;
    fixture.close()
}

/// The offer to edit is part of the report, not a line written beside it: the
/// text the shell records for the failure ends with it, so a repaint cannot
/// leave the report behind without the offer.
#[test]
fn the_deferred_offer_is_part_of_the_recorded_report() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    std::fs::write(
        fixture.config().join("init.fsh"),
        "alias ll = echo corrected\n",
    )?;
    let terminal = start(&fixture)?;
    terminal.send_line("llll one")?;
    terminal.wait_for_text("did you mean `ll`?", TIMEOUT)?;
    terminal.send_line("echo $last_error.rendered > rendered.txt")?;
    let written = fixture.workspace().join("rendered.txt");
    terminal.wait_for(
        |_| std::fs::read(&written).is_ok_and(|text| !text.is_empty()),
        TIMEOUT,
    )?;
    let rendered = String::from_utf8_lossy(&fixture.read_file("rendered.txt")?).into_owned();
    let recorded = rendered.trim_end();
    assert!(
        recorded.ends_with("press `e` to edit `ll one`"),
        "{recorded}"
    );
    assert_eq!(
        recorded.matches("press `e` to edit `ll one`").count(),
        1,
        "{recorded}"
    );
    fixture.close()
}

/// A terminal is not enough for the offer: the shell that runs a command from
/// `-c` exits without a prompt, so nothing would read the `e` it names.
#[test]
fn a_command_at_a_terminal_reports_the_correction_without_offering_an_edit() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "-c", "lss"])
        .size(ROWS, COLUMNS)
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    let screen = terminal.screen_text();
    assert_eq!(
        (status.exit_code(), status.signal()),
        (127, None),
        "{screen}"
    );
    assert!(screen.contains("did you mean `ls`?"), "{screen}");
    assert!(!screen.contains("press `e`"), "{screen}");
    assert_eq!(
        screen.lines().last(),
        Some("  ╰ help: did you mean `ls`?"),
        "{screen}"
    );
    fixture.close()
}

/// The plain line loop of a dumb terminal reads whole lines of its own, so the
/// `e` a deferred offer names would be run as a command, not open the line.
#[test]
fn the_line_repl_reports_the_correction_without_offering_an_edit() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    disable_welcome(&fixture)?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .env("TERM", "dumb")
        .size(ROWS, COLUMNS)
        .spawn()?;
    let prompt = format!("{} >", fixture.workspace().display());
    terminal.wait_for_text(&prompt, TIMEOUT)?;
    terminal.send_line("lss")?;
    terminal.wait_for_text("did you mean `ls`?", TIMEOUT)?;
    wait_for_screen_ending(&terminal, &prompt)?;
    let screen = terminal.screen_text();
    assert!(!screen.contains("press `e`"), "{screen}");
    terminal.send_line("exit 0")?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None), "{screen}");
    fixture.close()
}

/// The blocking form shows the whole line it would run, and running it goes
/// through the shell's dispatch, so an alias correction expands like a typed
/// alias.
#[test]
fn the_blocking_prompt_shows_the_line_it_runs() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    disable_welcome(&fixture)?;
    std::fs::write(
        fixture.config().join("init.fsh"),
        "alias ll = echo corrected\n",
    )?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--suggestion-mode", "blocking"])
        .size(ROWS, COLUMNS)
        .spawn()?;
    wait_for_screen(&terminal, &format!("\n{}", prompt(&fixture)))?;
    terminal.send_line("llll 'two words'")?;
    terminal.wait_for_text("run `ll 'two words'`? [y/N] > ", TIMEOUT)?;
    assert!(
        terminal.screen_text().contains(
            "help: did you mean `ll`?\n\
             run `ll 'two words'`? [y/N] >"
        ),
        "{}",
        terminal.screen_text()
    );
    terminal.send_line("y")?;
    terminal.wait_for_text("corrected two words", TIMEOUT)?;
    fixture.close()
}

/// The README's missing-command example: `gti status` is reported as a
/// diagnostic, suggests `git`, and offers the edit that fixes the line.
#[test]
fn the_readme_missing_command_example_is_pinned() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture)?;
    terminal.send_line("gti status")?;
    terminal.wait_for_text("did you mean `git`?", TIMEOUT)?;
    let screen = terminal.screen_text();
    assert!(
        screen.contains("error[FSH-EXEC-001]: gti: command not found"),
        "{screen}"
    );
    assert!(screen.contains("1 │ gti status"), "{screen}");
    assert!(
        screen.contains("press `e` to edit `git status`"),
        "{screen}"
    );
    fixture.close()
}

/// A suggestion is a command failure like any other: `try --status` catches
/// it and the run does not prompt or offer an edit.
#[test]
fn a_suggested_missing_command_is_caught_like_any_other_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    std::fs::write(
        fixture.config().join("init.fsh"),
        "alias ll = echo corrected\n",
    )?;
    let terminal = start(&fixture)?;
    terminal.send_line("try --status { llll } catch e { echo caught }")?;
    terminal.wait_for_text("caught", TIMEOUT)?;
    wait_for_screen_ending(&terminal, &format!("caught\n{}", prompt(&fixture)))?;
    assert!(
        !terminal.screen_text().contains("did you mean"),
        "{}",
        terminal.screen_text()
    );
    assert!(
        !terminal.screen_text().contains("press `e`"),
        "{}",
        terminal.screen_text()
    );
    fixture.close()
}

/// Declining the blocking correction leaves the one report already drawn and
/// the status it carries; it does not run the missing name and report it
/// again.
#[test]
fn declining_the_blocking_correction_reports_it_once() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    disable_welcome(&fixture)?;
    std::fs::write(
        fixture.config().join("init.fsh"),
        "alias ll = echo corrected\n",
    )?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--suggestion-mode", "blocking"])
        .size(ROWS, COLUMNS)
        .spawn()?;
    wait_for_screen(&terminal, &format!("\n{}", prompt(&fixture)))?;
    terminal.send_line("llll one")?;
    terminal.wait_for_text("run `ll one`? [y/N] > ", TIMEOUT)?;
    terminal.send_line("n")?;
    terminal.wait_for_text("[!] 127", TIMEOUT)?;
    assert_eq!(
        terminal.screen_text().matches("command not found").count(),
        1,
        "{}",
        terminal.screen_text()
    );
    assert!(!terminal.screen_text().contains("corrected"));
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

/// A listing at a terminal keeps the direct renderer for the layouts the
/// record presentation cannot express, and lets the records paint the rest.
#[test]
fn ls_at_a_terminal_keeps_the_listing_form_its_records_give_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("one/a.txt", b"a")?;
    fixture.create_file("one/b.txt", b"bb")?;
    fixture.create_file("two/c.txt", b"ccc")?;
    let terminal = start(&fixture)?;
    let prompt = prompt(&fixture);

    terminal.send_line("ls one")?;
    wait_for_screen_ending(
        &terminal,
        &format!("a.txt  b.txt\n\n2 files · 3B\n{prompt}"),
    )?;

    let one_per_line = format!("a.txt\nb.txt\n\n2 files · 3B\n{prompt}");
    for command in ["ls -1 one", "ls --format=single-column one"] {
        terminal.send_line(command)?;
        wait_for_screen_ending(&terminal, &one_per_line)?;
    }

    terminal.send_line("ls one two")?;
    wait_for_screen_ending(&terminal, &format!("3 files · 6B\n{prompt}"))?;

    terminal.send_line("ls --tree two")?;
    wait_for_screen_ending(&terminal, &format!("c.txt\n{prompt}"))?;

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

/// The session log puts a pipe in front of standard output, which is not a
/// redirect: `@table` still fits the terminal a person reads, exactly filling
/// it here, and the values it would need more of are cut.
#[test]
fn a_table_in_a_logged_session_is_fitted_to_the_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let columns = 60;
    let terminal = fixture
        .terminal(shell_executable()?)
        .env("FSH_SESSION_LOG", "1")
        .size(ROWS, columns)
        .spawn()?;
    // The prompt is wider than this terminal, so its end is the mark that the
    // shell is ready rather than its whole text.
    terminal.wait_for_text("work >", TIMEOUT)?;

    terminal.send_line(&format!(
        "let r = [{{name: \"{}\", note: \"{}\"}}]; $r | @table",
        "x".repeat(30),
        "y".repeat(30)
    ))?;
    let header = format!("| {:<27} | {:<26} |", "name", "note");
    let rule = format!("|{}|{}|", "-".repeat(29), "-".repeat(28));
    let row = format!(
        "| {:<27} | {:<26} |",
        format!("{}…", "x".repeat(26)),
        format!("{}…", "y".repeat(25))
    );
    assert_eq!(header.chars().count(), usize::from(columns));

    terminal.wait_for_text(&row, TIMEOUT)?;
    let screen = terminal.screen_text();
    let lines: Vec<&str> = screen.lines().collect();
    let first = lines
        .iter()
        .position(|line| *line == header)
        .expect("the table's header row");
    assert_eq!(lines[first..first + 3], [header, rule, row], "{screen}");

    terminal.send_line("exit")?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    fixture.close()
}
