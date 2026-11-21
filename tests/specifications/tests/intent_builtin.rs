// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `intent` turns a structured action into a plan the user can read and, with
//! `--run`, execute: it names what is missing instead of guessing, shows the
//! plan for both targets, composes with a pipeline, and never runs a
//! destructive action that was not confirmed.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use std::io;

fn run(fixture: &ShellFixture, script: &str) -> io::Result<ProcessOutput> {
    fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native", "-c", script])
        .run()
        .map_err(io::Error::other)
}

fn stdout(output: &ProcessOutput) -> String {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.capture.stderr.is_empty(), "{output:?}");
    String::from_utf8_lossy(&output.capture.stdout).into_owned()
}

fn action_names(listing: &str) -> Vec<&str> {
    listing
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next())
        .collect()
}

#[test]
fn the_schema_describes_exactly_the_actions_that_are_listed() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let listing = stdout(&run(&fixture, "intent --actions")?);
    assert!(
        listing.starts_with("Supported semantic actions:\n"),
        "{listing}"
    );
    let line = |name: &str| listing.lines().find(|l| l.trim_start().starts_with(name));
    assert_eq!(
        line("find_files "),
        Some(
            "  find_files           [safe] Find files under a directory by name, type, size and modification time."
        )
    );
    assert_eq!(
        line("delete_path "),
        Some(
            "  delete_path          [destructive] Delete a file, or a directory tree when recursive is set. (requires: path)"
        )
    );

    let schema: serde_json::Value =
        serde_json::from_str(&stdout(&run(&fixture, "intent --schema")?))?;
    let schema_names: Vec<&str> = schema["tools"]
        .as_array()
        .expect("the schema lists its tools")
        .iter()
        .map(|tool| tool["function"]["name"].as_str().expect("a tool is named"))
        .collect();
    assert_eq!(schema_names, action_names(&listing));
    fixture.close()
}

#[test]
fn a_plan_shows_the_capabilities_and_both_targets_without_running() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "plan.json",
        br#"{"kind":"find_files","root":"/tmp","extension":"log"}"#,
    )?;
    assert_eq!(
        stdout(&run(&fixture, "intent --file plan.json --explain")?),
        "find_files — Find files under a directory by name, type, size and modification time. (risk: safe)\n\
         capabilities: ReadDir(\"/tmp\")\n\
         fsh:   ff \"/tmp\" | filter name ~ \"\\.log\\$\"\n\
         posix: find '/tmp' -name '*.log'\n\
         (target: fsh, re-run with --run to execute)\n"
    );
    fixture.close()
}

#[test]
fn missing_information_is_named_and_what_is_understood_is_echoed() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "plan.json",
        br#"{"kind":"run_container","ports":[{"host_port":8000}]}"#,
    )?;
    assert_eq!(
        stdout(&run(&fixture, "intent --file plan.json")?),
        "I need more information before I can do that: image (the container image to run).\n\
         Understood so far: {\"kind\":\"run_container\",\"ports\":[{\"host_port\":8000}],\"detached\":false}\n"
    );
    fixture.close()
}

#[test]
fn an_executed_plan_feeds_a_pipeline_on_either_target() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("logs/a.log", b"x")?;
    fixture.create_file("logs/b.log", b"y")?;
    fixture.create_file("logs/notes.txt", b"z")?;
    fixture.create_file(
        "plan.json",
        br#"{"kind":"find_files","root":"logs","extension":"log"}"#,
    )?;
    assert_eq!(
        stdout(&run(&fixture, "intent --file plan.json --run | count")?),
        "2\n"
    );
    assert_eq!(
        stdout(&run(
            &fixture,
            "intent --file plan.json --target posix --run | count"
        )?),
        "2\n"
    );
    let posix = stdout(&run(
        &fixture,
        "intent --file plan.json --target posix --run",
    )?);
    let mut paths: Vec<&str> = posix.lines().collect();
    paths.sort_unstable();
    assert_eq!(paths, ["logs/a.log", "logs/b.log"]);
    fixture.close()
}

#[test]
fn an_informational_question_is_answered_without_a_plan() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "plan.json",
        br#"{"mode":"inform","info":{"kind":"signal","signal":"KILL"}}"#,
    )?;
    assert_eq!(
        stdout(&run(&fixture, "intent --file plan.json")?),
        "SIGKILL terminates a process immediately and cannot be caught, blocked or ignored.\n"
    );
    fixture.close()
}

#[test]
fn a_destructive_action_is_cancelled_unless_confirmed() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("victim.txt", b"keep me")?;
    fixture.create_file(
        "plan.json",
        br#"{"kind":"delete_path","path":"victim.txt"}"#,
    )?;
    assert_eq!(
        stdout(&run(&fixture, "intent --file plan.json --run")?),
        "intent: cancelled (delete_path was not confirmed)\n"
    );
    assert_eq!(fixture.read_file("victim.txt")?, b"keep me");
    fixture.close()
}
