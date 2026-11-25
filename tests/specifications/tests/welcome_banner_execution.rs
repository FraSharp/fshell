// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The welcome banner as the shell presents it: only on an interactive
//! terminal, never for a command, a script or piped input, and plain on a
//! non-UTF-8 locale or a dumb terminal.

use fshell_core::theme::Theme;
use fshell_engine::exe;
use fshell_repl::banner::{ASCII_BANNER, BannerInfo, BannerStyle, UNICODE_ART, render};
use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use fshell_test_support::terminal::{Terminal, visible_text};
use std::io;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);
const ROWS: u16 = 40;
const COLUMNS: u16 = 200;

fn prompt(fixture: &ShellFixture) -> String {
    format!("fshell-specification {} >", fixture.workspace().display())
}

fn run(fixture: &ShellFixture, args: &[&str]) -> io::Result<ProcessOutput> {
    fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"])
        .args(args)
        .run()
        .map_err(io::Error::other)
}

fn assert_output(output: &ProcessOutput, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        stdout,
        "{output:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        stderr,
        "{output:?}"
    );
}

fn start_with(
    fixture: &ShellFixture,
    envs: &[(&str, &str)],
    expected: &str,
) -> io::Result<Terminal> {
    let mut command = fixture.terminal(shell_executable()?).size(ROWS, COLUMNS);
    for (key, value) in envs {
        command = command.env(*key, *value);
    }
    let terminal = command.spawn()?;
    terminal.wait_for_text(expected, TIMEOUT)?;
    Ok(terminal)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn art_rows(screen: &str) -> bool {
    UNICODE_ART
        .iter()
        .all(|row| screen.lines().any(|line| line.starts_with(row)))
}

#[test]
fn a_command_prints_no_banner() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--native", "-c", "echo hi"])?;
    assert_output(&output, 0, "hi\n", "");
    fixture.close()
}

#[test]
fn a_script_prints_no_banner() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = fixture.create_file("hello.fsh", b"echo hi\n")?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native"])
        .arg(script.as_os_str())
        .run()
        .map_err(io::Error::other)?;
    assert_output(&output, 0, "hi\n", "");
    fixture.close()
}

#[test]
fn piped_input_prints_no_banner() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native"])
        .stdin(b"echo hi\n".to_vec())
        .run()
        .map_err(io::Error::other)?;
    assert_output(&output, 0, "hi\n", "");
    fixture.close()
}

#[test]
fn an_interactive_flag_does_not_add_a_banner_to_a_command() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--native", "-i", "-c", "echo hi"])?;
    assert_output(&output, 0, "hi\n", "");
    fixture.close()
}

#[test]
fn the_banner_is_drawn_before_the_first_prompt() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start_with(
        &fixture,
        &[("LC_ALL", "C.UTF-8"), ("LANG", "C.UTF-8")],
        &prompt(&fixture),
    )?;
    let screen = terminal.screen_text();
    let prompt_at = screen
        .find(&prompt(&fixture))
        .expect("the prompt is on screen");
    for row in UNICODE_ART {
        let at = screen.find(row).expect("the art row is on screen");
        assert!(
            at < prompt_at,
            "the art row follows the prompt: {row:?}\n{screen}"
        );
    }
    let target = exe::target().unwrap_or("unknown");
    assert!(screen.contains(&format!("version   {} ({target})", exe::version())));
    fixture.close()
}

#[test]
fn the_banner_names_the_running_version() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start_with(
        &fixture,
        &[("LC_ALL", "C.UTF-8"), ("LANG", "C.UTF-8")],
        &prompt(&fixture),
    )?;
    let target = exe::target().unwrap_or("unknown");
    let version = format!("version   {} ({target})", exe::version());
    assert!(terminal.screen_text().lines().any(|line| line == version));
    fixture.close()
}

#[test]
fn a_command_on_a_terminal_prints_no_banner() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native", "-c", "echo hi"])
        .size(ROWS, COLUMNS)
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    let screen = terminal.screen_text();
    assert_eq!(screen.trim(), "hi");
    assert!(!screen.lines().any(|line| line == ASCII_BANNER));
    fixture.close()
}

#[test]
fn no_color_keeps_the_banner_and_drops_sgr() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start_with(
        &fixture,
        &[
            ("LC_ALL", "C.UTF-8"),
            ("LANG", "C.UTF-8"),
            ("NO_COLOR", "1"),
        ],
        &prompt(&fixture),
    )?;
    let screen = terminal.screen_text();
    assert!(art_rows(&screen), "{screen}");

    let config_dir = fixture.config().to_string_lossy().to_string();
    let info = BannerInfo {
        version: exe::version(),
        target: exe::target().unwrap_or("unknown"),
        config_dir: &config_dir,
    };
    let plain = render(BannerStyle::Unicode, &info, false, &Theme::default_theme());
    let raw: Vec<u8> = terminal
        .raw_output()
        .into_iter()
        .filter(|byte| *byte != b'\r')
        .collect();
    assert!(
        contains(&raw, plain.as_bytes()),
        "the banner was not written without SGR"
    );
    fixture.close()
}

#[test]
fn a_dumb_terminal_gets_the_ascii_banner() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start_with(&fixture, &[("TERM", "dumb"), ("LC_ALL", "C.UTF-8")], " > ")?;
    let screen = terminal.screen_text();
    assert!(screen.lines().any(|line| line == ASCII_BANNER), "{screen}");
    let target = exe::target().unwrap_or("unknown");
    let version = format!("version   {} ({target})", exe::version());
    assert!(screen.lines().any(|line| line == version), "{screen}");
    for row in UNICODE_ART {
        assert!(!screen.lines().any(|line| line == row), "{screen}");
    }
    fixture.close()
}

#[test]
fn a_non_utf8_locale_gets_the_ascii_banner() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start_with(
        &fixture,
        &[("LC_ALL", "C"), ("LANG", "C"), ("TERM", "xterm-256color")],
        &prompt(&fixture),
    )?;
    let screen = terminal.screen_text();
    assert!(screen.lines().any(|line| line == ASCII_BANNER), "{screen}");
    let target = exe::target().unwrap_or("unknown");
    let version = format!("version   {} ({target})", exe::version());
    assert!(screen.lines().any(|line| line == version), "{screen}");
    for row in UNICODE_ART {
        assert!(!screen.lines().any(|line| line == row), "{screen}");
    }
    fixture.close()
}

#[test]
fn a_utf8_locale_gets_the_unicode_banner() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start_with(
        &fixture,
        &[("LC_ALL", "C.UTF-8"), ("LANG", "C.UTF-8")],
        &prompt(&fixture),
    )?;
    assert!(art_rows(&terminal.screen_text()));
    fixture.close()
}

#[test]
fn a_saved_welcome_false_hides_the_banner() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    std::fs::write(
        fixture.config().join("settings.toml"),
        "[options]\nwelcome = false\n",
    )?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .size(ROWS, COLUMNS)
        .spawn()?;
    let expected = format!("\n{}", prompt(&fixture));
    terminal.wait_for(|screen| visible_text(screen) == expected, TIMEOUT)?;
    assert_eq!(terminal.screen_text(), expected);
    fixture.close()
}
