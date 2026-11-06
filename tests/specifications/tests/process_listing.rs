// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `ps` as a pipeline source: a consumer that stops early ends the listing
//! quietly, and a utility failure becomes the command's status.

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

#[test]
fn a_consumer_that_stops_early_is_not_a_ps_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "set -o pipefail; ps | limit 1 | count")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.capture.stdout), "1\n");
    assert!(output.capture.stderr.is_empty(), "{output:?}");
    fixture.close()
}

#[test]
fn a_failing_utility_fails_ps_with_its_message() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "ps -p999999999")?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.capture.stderr).contains("ps: "),
        "{output:?}"
    );
    fixture.close()
}
