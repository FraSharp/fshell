// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Directory listing builtins as pipeline sources: `ls --tree` renders one
//! line per entry, `ls -R --ignore` prunes a whole subtree from its records,
//! `files` and `ff` walk a tree, and `watch` lists a directory once as
//! records when run on its own.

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

fn listing_fixture() -> io::Result<ShellFixture> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("src/main.rs", b"fn main() {}")?;
    fixture.create_file("src/.cache/old.rs", b"")?;
    fixture.create_file("notes.txt", b"notes")?;
    Ok(fixture)
}

#[test]
fn ls_options_select_and_order_the_entries() -> io::Result<()> {
    let fixture = listing_fixture()?;
    assert_stdout(&run(&fixture, "ls -1")?, "notes.txt\nsrc\n");
    assert_stdout(&run(&fixture, "ls -1 -r --exclude '*.txt'")?, "src\n");
    assert_stdout(
        &run(&fixture, "ls -1aI notes.txt src")?,
        ".cache\nmain.rs\n",
    );
    fixture.close()
}

#[test]
fn files_walks_the_visible_tree_as_records() -> io::Result<()> {
    let fixture = listing_fixture()?;
    assert_stdout(&run(&fixture, "files | count")?, "3\n");
    assert_stdout(
        &run(&fixture, "files src | filter extension == \"rs\" | count")?,
        "1\n",
    );
    fixture.close()
}

#[test]
fn ff_reads_predicates_and_paths_from_its_operands() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let main = std::fs::canonicalize(fixture.workspace().join("src/main.rs"))?;
    assert_stdout(
        &run(
            &fixture,
            "ff --sort --paths name = \"*.rs\" and type = file",
        )?,
        &format!("{}\n", main.display()),
    );
    assert_stdout(
        &run(&fixture, "ff --count --hidden name = \"*.rs\"")?,
        "2\n",
    );
    assert_stdout(&run(&fixture, "ff --count -- src")?, "1\n");
    fixture.close()
}

/// `ls` colours a name by the user's `LS_COLORS`: by file kind, and for a
/// plain file by its name's suffix in any case; what `LS_COLORS` leaves out
/// keeps the theme's colour, and `--color=never` draws no colour at all.
#[test]
fn ls_colours_names_by_ls_colors() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.RS", b"")?;
    fixture.create_file("plain", b"")?;
    fixture.create_file("run.sh", b"")?;
    fixture.create_directory("dir")?;
    let listing = |colour: &str| -> io::Result<ProcessOutput> {
        fixture
            .command(shell_executable()?)
            .env("LS_COLORS", "di=01;34:ex=31:*.rs=33:fi=0:malformed")
            .args([
                "--no-dym",
                "--native",
                "-c",
                &format!("/bin/chmod +x run.sh; /bin/ln -s plain link; ls --color={colour}"),
            ])
            .run()
            .map_err(io::Error::other)
    };
    assert_stdout(
        &listing("always")?,
        "\x1b[33ma.RS\x1b[0m\n\x1b[01;34mdir\x1b[0m\n\x1b[38;2;121;192;255mlink\x1b[0m\nplain\n\x1b[31mrun.sh\x1b[0m\n",
    );
    fixture.reset()?;
    fixture.create_file("a.RS", b"")?;
    fixture.create_file("plain", b"")?;
    fixture.create_file("run.sh", b"")?;
    fixture.create_directory("dir")?;
    assert_stdout(&listing("never")?, "a.RS\ndir\nlink\nplain\nrun.sh\n");
    fixture.close()
}
