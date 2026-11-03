// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Directory listing builtins as pipeline sources: `ls --tree` renders one
//! line per entry, `ls -R --ignore` prunes a whole subtree from its records,
//! and `watch` lists a directory once as records when run on its own.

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

fn assert_stdout(output: &ProcessOutput, stdout: &str) {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.capture.stdout), stdout);
    assert!(output.capture.stderr.is_empty(), "{output:?}");
}

#[test]
fn tree_listing_renders_the_root_then_one_line_per_nested_entry() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("tree/root.txt", b"root")?;
    fixture.create_file("tree/sub/nested.txt", b"nested")?;
    let root = std::fs::canonicalize(fixture.workspace().join("tree"))?;
    assert_stdout(
        &run(&fixture, "ls --tree tree")?,
        &format!(
            "{}\n├── root.txt\n└── sub\n    └── nested.txt\n",
            root.display()
        ),
    );
    assert_stdout(&run(&fixture, "ls --tree tree | count")?, "4\n");
    fixture.close()
}

#[test]
fn recursive_listing_prunes_an_ignored_directory_and_everything_under_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("repo/.git/config", b"gitconfig")?;
    fixture.create_directory("repo/.git/objects")?;
    fixture.create_file("repo/src/main.rs", b"fn main() {}")?;
    fixture.create_file("repo/README.md", b"# Repo")?;
    assert_stdout(
        &run(&fixture, "ls -R --ignore=.git repo | map name | @json")?,
        "{\"name\":\"README.md\"}\n{\"name\":\"src\"}\n{\"name\":\"src/main.rs\"}\n",
    );
    fixture.close()
}

#[test]
fn watch_alone_lists_visible_entries_once_as_typed_records() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("watched/root.txt", b"root")?;
    fixture.create_file("watched/.hidden", b"hidden")?;
    fixture.create_file("watched/sub/nested.txt", b"nested")?;
    assert_stdout(
        &run(
            &fixture,
            "watch watched | sort name | map name type | @json",
        )?,
        "{\"name\":\"root.txt\",\"type\":\"file\"}\n{\"name\":\"sub\",\"type\":\"dir\"}\n",
    );
    assert_stdout(
        &run(
            &fixture,
            "watch watched | filter name == \"root.txt\" | map size | @json",
        )?,
        "{\"size\":4}\n",
    );
    fixture.close()
}
