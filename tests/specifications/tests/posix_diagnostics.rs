// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A POSIX run writes POSIX text: no code, no frame, no debug formatting,
//! unless the user explicitly chose another format.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn run(fixture: &ShellFixture, args: &[&str]) -> io::Result<ProcessOutput> {
    command(fixture)?.args(args).run().map_err(io::Error::other)
}

fn stderr(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stderr).into_owned()
}

#[test]
fn a_syntax_error_is_posix_text_and_exits_two() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--posix", "-c", ")"])?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        stderr(&output),
        "fsh: -c: line 1: syntax error\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_syntax_error_names_the_file_and_line_it_is_in() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = fixture.create_file("bad.sh", b"#!/bin/sh\necho start\nif ) then\n")?;
    let output = run(&fixture, &["--posix", &script.to_string_lossy()])?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        stderr(&output),
        format!("{}: line 3: syntax error\n", script.display()),
        "{output:?}"
    );
    let output = run(&fixture, &["--posix", "-c", "echo a &&"])?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        stderr(&output),
        "fsh: -c: line 1: syntax error: unexpected end of file\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_sourced_shell_file_names_itself_in_its_syntax_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = fixture.create_file("lib.sh", b"echo loaded\nif ) then\n")?;
    let output = run(
        &fixture,
        &["--native", "-c", "source --bash lib.sh; echo status=$?"],
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"status=1\n", "{output:?}");
    assert_eq!(
        stderr(&output),
        format!(
            "{}:2:4: error[FSH-PARSE-007]: syntax error\n",
            script.display()
        ),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn an_unknown_option_is_refused_and_named_as_typed() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (source, message) in [
        ("cd --frobnicate /", "cd: --frobnicate: invalid option\n"),
        ("cd -q /", "cd: -q: invalid option\n"),
        ("cd -Lq /", "cd: -q: invalid option\n"),
        ("pwd -q", "pwd: -q: invalid option\n"),
        ("pwd --frobnicate", "pwd: --frobnicate: invalid option\n"),
        ("umask -Q", "umask: -Q: invalid option\n"),
        ("alias -Q", "alias: -Q: invalid option\n"),
        ("unalias -Q", "unalias: -Q: invalid option\n"),
        ("hash -Q", "hash: -Q: invalid option\n"),
        ("type -Q", "type: -Q: invalid option\n"),
        ("command -Q", "command: -Q: invalid option\n"),
        ("command --bad", "command: --bad: invalid option\n"),
    ] {
        let output = run(&fixture, &["--posix", "-c", source])?;
        assert_eq!(output.status.code(), Some(2), "{source}: {output:?}");
        assert_eq!(output.capture.stdout, b"", "{source}: {output:?}");
        assert_eq!(stderr(&output), message, "{source}: {output:?}");
    }
    fixture.close()
}

#[test]
fn a_missing_command_keeps_the_posix_wording() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--posix", "-c", "nosuchcmd"])?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert_eq!(
        stderr(&output),
        "nosuchcmd: command not found\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn an_explicit_human_format_reports_a_posix_syntax_error_richly() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--posix", "--error-format", "human", "-c", ")"])?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        stderr(&output),
        "error[FSH-PARSE-007]: syntax error\n  \
         ╭▸ <command-line>:1:1\n  \
         │\n\
         1 │ )\n  \
         ╰╴━\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn an_explicit_json_format_reports_the_posix_code() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, &["--posix", "--error-format", "json", "-c", ")"])?;
    let text = stderr(&output);
    let record: serde_json::Value = serde_json::from_str(text.trim_end()).expect("a JSON object");
    assert_eq!(record["code"], "FSH-PARSE-007");
    assert_eq!(record["labels"][0]["line"], 1);
    assert_eq!(record["labels"][0]["column"], 1);
    assert!(
        record["rendered"]
            .as_str()
            .is_some_and(|rendered| rendered.contains("syntax error")),
        "{record}"
    );
    fixture.close()
}

#[test]
fn a_script_names_itself_in_the_label() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = fixture.create_file("bad.sh", b"#!/bin/sh\nfor\n")?;
    let output = run(
        &fixture,
        &["--error-format", "human", &script.to_string_lossy()],
    )?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        stderr(&output),
        format!(
            "error[FSH-PARSE-007]: syntax error\n  \
             ╭▸ {}:2:4\n  \
             │\n\
             2 │ for\n  \
             ╰╴   ━\n",
            script.display()
        ),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn posix_text_never_uses_debug_formatting() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for source in [")", "for", "case"] {
        let output = run(&fixture, &["--posix", "-c", source])?;
        let text = stderr(&output);
        for debug in ["ParsingAtEndOfInput", "Tokenizing", "ParsingNear", " { "] {
            assert!(
                !text.contains(debug),
                "{source}: {debug} leaked into {text:?}"
            );
        }
    }
    fixture.close()
}

#[test]
fn an_explicit_compact_format_is_one_line_with_the_code() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        &["--posix", "--error-format", "compact", "-c", ")"],
    )?;
    assert_eq!(
        stderr(&output),
        "<command-line>:1:1: error[FSH-PARSE-007]: syntax error\n",
        "{output:?}"
    );
    fixture.close()
}
