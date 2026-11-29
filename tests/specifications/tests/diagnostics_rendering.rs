// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Every rendering format, and what the destination decides: `Auto` is human
//! on a terminal and compact elsewhere, colour follows the environment and the
//! setting, and the record's `rendered` text is deterministic.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture.command(shell_executable()?).args(["--no-dym"]))
}

fn run(fixture: &ShellFixture, args: &[&str]) -> io::Result<ProcessOutput> {
    command(fixture)?.args(args).run().map_err(io::Error::other)
}

fn stderr(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stderr).into_owned()
}

const DIVISION: &str = "let r = 1 / 0";

#[test]
fn a_pipe_gets_the_compact_form() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--no-color", "--native", "-c", DIVISION])?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        stderr(&output),
        "<command-line>:1:9: error[FSH-MATH-001]: division by zero\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_missing_command_through_a_pipe_is_compact_yet_still_corrects() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // A near miss with "did you mean" left enabled: the pipe gets the compact
    // report, and the correction is part of it, colourless like the rest.
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--native", "-c", "echoo hi"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(
        stderr(&output),
        "<command-line>:1:1: error[FSH-EXEC-001]: echoo: command not found\n  \
         help: did you mean `echo`?\n",
        "{output:?}"
    );
    assert!(!output.capture.stderr.contains(&0x1b), "{output:?}");
    fixture.close()
}

#[test]
fn an_explicit_human_format_draws_the_frame() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &[
            "--no-color",
            "--native",
            "--error-format",
            "human",
            "-c",
            DIVISION,
        ],
    )?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        stderr(&output),
        "error[FSH-MATH-001]: division by zero\n  \
         ╭▸ <command-line>:1:9\n  \
         │\n\
         1 │ let r = 1 / 0\n  \
         ╰╴        ━━━━━\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn explain_names_the_code_and_this_occurrence() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &[
            "--no-color",
            "--native",
            "--error-format",
            "explain",
            "-c",
            DIVISION,
        ],
    )?;
    assert_eq!(
        stderr(&output),
        "DivisionByZero: FSH-MATH-001\n  \
         arithmetic, error, engine\n\n  \
         Attempted to divide or modulo by zero.\n\n  \
         this: division by zero\n  \
         at: <command-line>:1:9\n  \
         docs: https://github.com/FraSharp/fshell/blob/HEAD/docs/ERRORS.md#fsh-math-001\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn json_is_one_ndjson_line_with_the_same_record_the_catch_binding_gets() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &[
            "--no-color",
            "--native",
            "--error-format",
            "json",
            "-c",
            DIVISION,
        ],
    )?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = stderr(&output);
    assert!(!text.contains('\u{1b}'), "JSON carries no colour: {text}");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "NDJSON is one object per line: {text}");
    let record: serde_json::Value = serde_json::from_str(lines[0]).expect("valid JSON");
    assert_eq!(record["schema_version"], 1);
    assert_eq!(record["code"], "FSH-MATH-001");
    assert_eq!(record["class"], "engine");
    assert_eq!(record["labels"][0]["line"], 1);
    assert_eq!(record["labels"][0]["column"], 9);
    let rendered = record["rendered"].as_str().expect("rendered text");
    assert!(
        rendered.starts_with("error[FSH-MATH-001]: division by zero\n"),
        "{rendered}"
    );
    assert!(rendered.contains('╭'), "{rendered}");
    assert!(!rendered.contains('\u{1b}'), "{rendered}");
    fixture.close()
}

#[test]
fn the_records_rendered_text_does_not_follow_the_terminal_width() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let narrow = command(&fixture)?
        .env("COLUMNS", "40")
        .args([
            "--no-color",
            "--native",
            "--error-format",
            "json",
            "-c",
            DIVISION,
        ])
        .run()
        .map_err(io::Error::other)?;
    let wide = command(&fixture)?
        .env("COLUMNS", "200")
        .args([
            "--no-color",
            "--native",
            "--error-format",
            "json",
            "-c",
            DIVISION,
        ])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(stderr(&narrow), stderr(&wide));
    fixture.close()
}

/// A source line wider than the terminal is trimmed around its label rather
/// than wrapped, so the marker stays under the text it points at.
#[test]
fn a_narrow_terminal_trims_the_source_line_around_the_label() -> io::Result<()> {
    const LONG: &str = "let some_long_variable_name = \"padding padding padding\" + 1 / 0";
    let fixture = ShellFixture::new()?;
    let report = |columns: &str| -> io::Result<String> {
        let output = command(&fixture)?
            .env("COLUMNS", columns)
            .args([
                "--no-color",
                "--native",
                "--error-format",
                "human",
                "-c",
                LONG,
            ])
            .run()
            .map_err(io::Error::other)?;
        Ok(stderr(&output))
    };
    let narrow = report("40")?;
    let wide = report("200")?;
    assert_eq!(
        narrow,
        "error[FSH-MATH-001]: division by zero\n  \
         ╭▸ <command-line>:1:59\n  \
         │\n\
         1 │ …ng padding\" + 1 / 0\n  \
         ╰╴               ━━━━━\n",
        "{narrow}"
    );
    assert!(wide.contains(&format!("1 │ {LONG}\n")), "{wide}");
    fixture.close()
}

#[test]
fn colour_follows_the_setting_and_no_color() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let always = run(
        &fixture,
        &[
            "--native",
            "-c",
            "config set error_color always; let r = 1 / 0",
        ],
    )?;
    assert!(
        stderr(&always).contains("\u{1b}[1;31merror\u{1b}[0m"),
        "an always setting colours a pipe: {always:?}"
    );
    let never = run(
        &fixture,
        &[
            "--native",
            "-c",
            "config set error_color never; let r = 1 / 0",
        ],
    )?;
    assert!(
        !stderr(&never).contains('\u{1b}'),
        "a never setting writes no escapes: {never:?}"
    );
    let forbidden = command(&fixture)?
        .env("NO_COLOR", "1")
        .args([
            "--native",
            "-c",
            "config set error_color always; let r = 1 / 0",
        ])
        .run()
        .map_err(io::Error::other)?;
    assert!(
        !stderr(&forbidden).contains('\u{1b}'),
        "NO_COLOR overrides the setting: {forbidden:?}"
    );
    fixture.close()
}

#[test]
fn a_dumb_terminal_draws_ascii() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .env("TERM", "dumb")
        .args(["--native", "--error-format", "human", "-c", DIVISION])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(
        stderr(&output),
        "error[FSH-MATH-001]: division by zero\n \
         --> <command-line>:1:9\n  \
         |\n\
         1 | let r = 1 / 0\n  \
         |         ^^^^^\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_redirected_file_gets_the_compact_form_and_dev_null_gets_nothing() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &[
            "--no-color",
            "--native",
            "-c",
            "definitely_missing 2>errors.txt",
        ],
    )?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(stderr(&output), "", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&fixture.read_file("errors.txt")?),
        "<command-line>:1:1: error[FSH-EXEC-001]: definitely_missing: command not found\n"
    );

    let output = run(
        &fixture,
        &[
            "--no-color",
            "--native",
            "-c",
            "definitely_missing 2>/dev/null",
        ],
    )?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(stderr(&output), "", "{output:?}");
    fixture.close()
}

#[test]
fn an_explicit_format_reaches_a_redirected_file() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &[
            "--no-color",
            "--native",
            "--error-format",
            "human",
            "-c",
            "definitely_missing 2>human.txt",
        ],
    )?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    let written = String::from_utf8_lossy(&fixture.read_file("human.txt")?).into_owned();
    assert!(written.contains("FSH-EXEC-001"), "{written}");
    assert!(written.contains('╭'), "{written}");
    assert!(!written.contains('\u{1b}'), "{written}");
    fixture.close()
}

#[test]
fn an_advisory_names_its_severity() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &["--no-color", "--native", "-c", "lint \"echo hi |\""],
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(
        stderr(&output).contains("warning[FSH-LNT-002]"),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn the_ascii_option_draws_ascii() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &[
            "--no-color",
            "--ascii",
            "--native",
            "--error-format",
            "human",
            "-c",
            DIVISION,
        ],
    )?;
    assert_eq!(
        stderr(&output),
        "error[FSH-MATH-001]: division by zero\n \
         --> <command-line>:1:9\n  \
         |\n\
         1 | let r = 1 / 0\n  \
         |         ^^^^^\n",
        "{output:?}"
    );
    fixture.close()
}
