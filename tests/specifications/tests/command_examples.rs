// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The examples a specification gives for a command with structured output,
//! executed.
//!
//! Help teaches a command by its examples, so an example that does not run is
//! a help entry that misleads. Each one runs through the built `fsh` against a
//! tree that holds what the examples are about — sources under `src`, a
//! readable repository — and has to end with a status of its own, without a
//! diagnostic, a panic or a failed write.

use fshell_engine::Env;
use fshell_engine::command::CommandSpec;
use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;
use std::path::Path;

/// Examples an invocation with `-c` cannot run, and why. Nothing else is left
/// out: an example whose input is inconvenient is a defect in the example.
const NOT_RUN_HERE: &[(&str, &str, &str)] = &[(
    "out",
    "out --back 2 | map name",
    "the session keeps the results it showed in memory, so only the interactive shell has one to reach",
)];

/// An example that follows a command line its explanation names, which the
/// fixture runs first.
const PRECEDING_LINES: &[(&str, &str)] = &[(
    "undo",
    // The example undoes this line, which empties the file it writes.
    "sort notes.txt > notes.txt",
)];

/// Examples whose exit status is the machine's answer rather than the shell's.
const HOST_STATUS: &[(&str, &str, &str)] = &[(
    "grep",
    "ps | grep -i fsh",
    "grep reports 1 when no process matches, and which processes run is the host's",
)];

/// Where `owner`'s `input` sits in a table of exemptions.
fn listed(
    table: &'static [(&'static str, &'static str, &'static str)],
    owner: &str,
    input: &str,
) -> Option<usize> {
    table
        .iter()
        .position(|(name, example, _)| *name == owner && *example == input)
}

/// Every registered specification whose output is records, and examples of
/// each, at the path help documents it by.
fn structured_specs() -> Vec<(String, &'static CommandSpec)> {
    fn collect(
        spec: &'static CommandSpec,
        owner: &str,
        into: &mut Vec<(String, &'static CommandSpec)>,
    ) {
        let path = if owner.is_empty() {
            spec.name.to_string()
        } else {
            format!("{owner} {}", spec.name)
        };
        if spec.contract.query || spec.contract.schema.is_some() {
            into.push((path.clone(), spec));
        }
        for sub in spec.signature.subcommands {
            collect(sub, &path, into);
        }
    }

    let env = Env::for_command();
    fshell_builtins::init(&env);
    let mut specs = Vec::new();
    for spec in env.command_specs() {
        collect(spec, "", &mut specs);
    }
    specs
}

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn run(fixture: &ShellFixture, script: &str) -> Result<ProcessOutput, io::Error> {
    command(fixture)?
        .args(["--native", "-c", script])
        .run()
        .map_err(io::Error::other)
}

fn run_git(directory: &Path, args: &[&str]) -> io::Result<std::process::Output> {
    std::process::Command::new("git")
        .current_dir(directory)
        .env_clear()
        .env("HOME", directory)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Specification")
        .env("GIT_AUTHOR_EMAIL", "spec@example.com")
        .env("GIT_COMMITTER_NAME", "Specification")
        .env("GIT_COMMITTER_EMAIL", "spec@example.com")
        .env("LANG", "C")
        .args(args)
        .output()
}

/// A repository whose single commit is a file the worktree has changed since,
/// so `git status` has a change to report and `git log` a commit to walk.
fn repository(fixture: &ShellFixture) -> io::Result<()> {
    fixture.create_file("tracked.txt", b"first\n")?;
    let workspace = fixture.workspace();
    for args in [
        vec!["-c", "init.defaultBranch=main", "init", "--quiet"],
        vec!["add", "tracked.txt"],
        vec!["commit", "--quiet", "-m", "first commit"],
    ] {
        let output = run_git(&workspace, &args)?;
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::write(workspace.join("tracked.txt"), b"changed\n")
}

/// The tree the examples are about: sources under `src`, their copy under the
/// home directory, a notes file for `undo` and a log for `ff` to find.
fn prepare(fixture: &ShellFixture) -> io::Result<()> {
    fixture.create_file("src/main.rs", b"// TODO: parse the options\nfn main() {}\n")?;
    fixture.create_file("src/lib.rs", b"pub fn run() {}\n")?;
    fixture.create_file("notes.txt", b"beta\nalpha\ngamma\n")?;
    fixture.create_file("data.csv", b"name,size\nalpha,10\nbeta,20\n")?;
    fixture.create_file("debug.log", b"compiled\n")?;
    let home = fixture.home().join("src");
    std::fs::create_dir_all(&home)?;
    std::fs::write(home.join("main.rs"), b"fn main() {}\n")?;
    repository(fixture)
}

/// What one run of an example shows: it ends, its status is its own, and it
/// reports nothing the reader would take for the command's answer.
fn defects(owner: &str, input: &str, output: &ProcessOutput, succeeds: bool) -> Vec<String> {
    let mut problems = Vec::new();
    if output.status.code().is_none() {
        problems.push(format!("{owner}: `{input}` ended as {}", output.status));
    }
    if succeeds && output.status.code() != Some(0) {
        problems.push(format!("{owner}: `{input}` exited with {}", output.status));
    }
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    for (needle, what) in [
        ("error[FSH-", "a diagnostic"),
        ("panicked", "a panic"),
        ("Broken pipe", "a failed write"),
    ] {
        if stderr.contains(needle) {
            problems.push(format!(
                "{owner}: `{input}` printed {what}: {}",
                stderr.trim_end()
            ));
        }
    }
    problems
}

#[test]
fn every_example_of_a_structured_command_runs() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let specs = structured_specs();
    assert!(!specs.is_empty(), "no builtin has structured output");

    let mut problems = Vec::new();
    let mut exempt = vec![false; NOT_RUN_HERE.len()];
    let mut host = vec![false; HOST_STATUS.len()];
    let total: usize = specs.iter().map(|(_, spec)| spec.examples.len()).sum();
    let mut ran = 0;
    for (owner, spec) in specs {
        for example in spec.examples {
            let input = example.input;
            if let Some(index) = listed(NOT_RUN_HERE, &owner, input) {
                exempt[index] = true;
                continue;
            }
            let host_status = listed(HOST_STATUS, &owner, input);
            if let Some(index) = host_status {
                host[index] = true;
            }
            fixture.reset()?;
            prepare(&fixture)?;
            for (prepared_for, line) in PRECEDING_LINES {
                if *prepared_for != owner {
                    continue;
                }
                match run(&fixture, line) {
                    Ok(output) if output.status.code() == Some(0) => {}
                    Ok(output) => problems.push(format!(
                        "{owner}: `{line}` before `{input}` exited with {}",
                        output.status
                    )),
                    Err(error) => {
                        problems.push(format!("{owner}: `{line}` before `{input}`: {error}"));
                    }
                }
            }
            let succeeds = host_status.is_none();
            match run(&fixture, input) {
                Ok(output) => problems.extend(defects(&owner, input, &output, succeeds)),
                Err(error) => problems.push(format!("{owner}: `{input}` did not finish: {error}")),
            }
            ran += 1;
        }
    }
    for ((owner, input, _), matched) in NOT_RUN_HERE.iter().zip(exempt) {
        assert!(matched, "{owner}: `{input}` is not an example to leave out");
    }
    for ((owner, input, _), matched) in HOST_STATUS.iter().zip(host) {
        assert!(
            matched,
            "{owner}: `{input}` is not an example with a host status"
        );
    }
    fixture.close()?;
    assert_eq!(
        ran + NOT_RUN_HERE.len(),
        total,
        "every example either ran or is one of the exemptions"
    );
    assert_eq!(problems, Vec::<String>::new());
    Ok(())
}
