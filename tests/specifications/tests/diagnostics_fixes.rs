// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A diagnostic can carry a concrete edit. The record names the exact source,
//! byte range and replacement, so a caller that holds that source can apply it
//! without guessing.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn json_record(output: &ProcessOutput) -> serde_json::Value {
    serde_json::from_str(String::from_utf8_lossy(&output.capture.stderr).trim_end())
        .expect("one JSON object")
}

#[test]
fn a_misspelt_field_becomes_a_machine_applicable_replacement() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "--error-format", "json", "-c", "ls | sort sise"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let record = json_record(&output);
    assert_eq!(record["code"], "FSH-PIPE-004");
    assert_eq!(record["fix"], "did you mean `size`?", "{record}");
    let fixes = record["fixes"].as_array().expect("fixes");
    assert_eq!(fixes.len(), 1, "{record}");
    assert_eq!(fixes[0]["applicability"], "machine-applicable");
    assert_eq!(fixes[0]["description"], "did you mean `size`?");
    let edit = &fixes[0]["edits"][0];
    assert_eq!(edit["source"], "<command-line>");
    assert_eq!(edit["offset"], 10);
    assert_eq!(edit["length"], 4);
    assert_eq!(edit["replacement"], "size");
    fixture.close()
}

#[test]
fn a_human_report_names_the_fix() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "--error-format",
            "human",
            "-c",
            "ls | sort sise",
        ])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    assert!(
        stderr.ends_with(
            "help: did you mean `size`?\n  \
             ╭╴\n\
             1 - ls | sort sise\n\
             1 + ls | sort size\n  \
             ╰╴\n"
        ),
        "{stderr}"
    );
    fixture.close()
}

/// An unfinished construct offers the text that closes it, inserted at the
/// end of the input. Where the closer belongs is a guess, so the edit is not
/// applied without asking.
#[test]
fn an_unfinished_construct_offers_its_closer() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (script, offset, replacement) in [
        ("let t = \"hi", 11, "\""),
        ("if true {", 9, "}"),
        ("echo 'abc", 9, "'"),
    ] {
        let output = command(&fixture)?
            .args(["--native", "--error-format", "json", "-c", script])
            .run()
            .map_err(io::Error::other)?;
        assert_eq!(output.status.code(), Some(1), "{script}: {output:?}");
        let record = json_record(&output);
        assert_eq!(record["code"], "FSH-PARSE-003", "{script}: {record}");
        let fix = &record["fixes"][0];
        assert_eq!(
            fix["applicability"], "maybe-incorrect",
            "{script}: {record}"
        );
        assert_eq!(
            fix["description"],
            format!("add `{replacement}` to close it"),
            "{script}: {record}"
        );
        let edit = &fix["edits"][0];
        assert_eq!(edit["offset"], offset, "{script}: {record}");
        assert_eq!(edit["length"], 0, "{script}: {record}");
        assert_eq!(edit["replacement"], replacement, "{script}: {record}");
    }
    fixture.close()
}
