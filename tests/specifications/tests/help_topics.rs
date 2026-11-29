//! `help` answers for a command from its specification, the text the
//! command's own `--help` prints, and for anything else from its topics. The
//! text is laid out for the terminal that reads it, wrapped without splitting
//! a word, and paged only when it is taller than the screen; a help that is
//! not going to a terminal is laid out at a document's width.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::terminal::visible_text;
use std::io;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

fn prompt(fixture: &ShellFixture) -> String {
    format!("fshell-specification {} >", fixture.workspace().display())
}

/// Where `section` first appears, among the lines of `text`.
fn at(lines: &[&str], section: &str) -> usize {
    lines
        .iter()
        .position(|line| *line == section || line.starts_with(section))
        .expect(section)
}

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
    for name in ["bind", "read"] {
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

#[test]
fn the_verbose_and_example_views_of_a_command_come_from_its_specification() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let summary = "Sort pipeline items, or a list, by value or by a field";
    let verbose = stdout(&fixture, "help sort -v")?;
    assert_eq!(
        verbose.lines().next(),
        Some(format!("sort - {summary}").as_str())
    );
    assert_eq!(verbose, stdout(&fixture, "help sort")?);
    let examples = stdout(&fixture, "help sort --examples")?;
    let mut lines = examples.lines();
    assert_eq!(lines.next(), Some(format!("sort — {summary}").as_str()));
    assert_eq!(lines.next(), Some("  ls | sort size desc"));
    fixture.close()
}

#[test]
fn the_listings_name_each_command_once_from_its_specification() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let names = stdout(&fixture, "help -t")?;
    let names: Vec<&str> = names.lines().collect();
    assert_eq!(names.iter().filter(|name| **name == "sort").count(), 1);
    assert_eq!(
        stdout(&fixture, "help sort | map category")?,
        "{\"category\":\"builtin\"}\n"
    );
    fixture.close()
}

#[test]
fn an_unknown_topic_fails_with_a_diagnostic() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for source in ["help nosuchtopic", "help --examples nosuchtopic"] {
        let output = fixture
            .command(shell_executable()?)
            .args(["--no-color", "--native", "-c", source])
            .run()
            .map_err(io::Error::other)?;
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert_eq!(output.capture.stdout, b"", "{source}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stderr),
            "<command-line>:1:1: error[FSH-BLT-005]: help: no entry for 'nosuchtopic'\n  \
             help: run `help` for the available topics\n",
            "{source}: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn help_without_a_terminal_is_wrapped_at_the_default_width() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = fixture
        .command(shell_executable()?)
        .env("COLUMNS", "200")
        .args(["--no-color", "--native", "-c", "help ls"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let help = String::from_utf8_lossy(&output.capture.stdout);
    assert!(
        help.lines().all(|line| line.chars().count() <= 80),
        "{help}"
    );
    assert!(
        help.contains(
            "Lists each DIRECTORY, the current one by default. At a terminal every listing is\n\
             drawn from these records: a grid, one entry per line with `-1`,\n\
             `--format=single-column` or `-i`, the long form with `-l` or `-v`, an indented\n"
        ),
        "{help}"
    );
    fixture.close()
}

#[test]
fn help_on_a_narrow_terminal_is_wrapped_to_its_width() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--no-color", "--native", "-c", "help ls"])
        .env("PAGER", "cat")
        .size(24, 40)
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    let raw = String::from_utf8_lossy(&terminal.raw_output()).into_owned();
    let lines: Vec<&str> = raw
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    assert!(lines.iter().all(|line| line.chars().count() <= 40), "{raw}");
    assert!(
        lines.contains(&"Usage: ls [OPTION]... [DIRECTORY]..."),
        "{raw}"
    );
    let usage = at(&lines, "Usage: ls");
    let examples = at(&lines, "Examples:");
    let description = at(&lines, "Lists each DIRECTORY");
    let arguments = at(&lines, "Arguments:");
    assert!(usage < examples, "{raw}");
    assert!(examples < description, "{raw}");
    assert!(description < arguments, "{raw}");
    assert!(raw.contains("details"), "a word was split:\n{raw}");
    assert!(!raw.contains("detai ls"), "a word was split:\n{raw}");
    fixture.close()
}

#[test]
fn help_that_fits_the_screen_returns_to_the_prompt_without_paging() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    std::fs::write(
        fixture.config().join("settings.toml"),
        "[options]\nwelcome = false\n",
    )?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--no-color", "--native"])
        .size(44, 200)
        .spawn()?;
    let prompt = prompt(&fixture);
    terminal.wait_for(
        |screen| visible_text(screen) == format!("\n{prompt}"),
        TIMEOUT,
    )?;
    terminal.send_line("help ls")?;
    terminal.wait_for(
        |screen| {
            let text = visible_text(screen);
            !screen.alternate_screen()
                && text.contains("Usage: ls")
                && text.ends_with(prompt.trim_end())
        },
        TIMEOUT,
    )?;
    let raw = String::from_utf8_lossy(&terminal.raw_output()).into_owned();
    let usage = raw.find("Usage: ls").expect("Usage: ls");
    let examples = raw.find("Examples:").expect("Examples:");
    let arguments = raw.find("Arguments:").expect("Arguments:");
    assert!(usage < examples && examples < arguments, "{raw}");
    assert!(raw.contains("details"), "a word was split:\n{raw}");
    assert!(!raw.contains("detai ls"), "a word was split:\n{raw}");
    terminal.send_line("exit")?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    fixture.close()
}
