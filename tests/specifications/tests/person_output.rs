// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Which output reaches a person: a terminal gets the shell's own rendering of
//! a value — the record table, the collapsed nested record, a scalar's text —
//! while a pipe keeps the bytes the value has always been. A shell answering
//! to the POSIX contract writes what the command wrote, terminal or not.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use fshell_tty::ansi::strip;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);
const ROWS: u16 = 40;
const COLUMNS: u16 = 200;
const SHORT_ROWS: u16 = 24;

fn run(fixture: &ShellFixture, script: &str) -> io::Result<ProcessOutput> {
    fixture
        .command(shell_executable()?)
        .args(["--native", "-c", script])
        .run()
        .map_err(io::Error::other)
}

/// Run `args` on a terminal and return the screen once the shell has left.
fn on_terminal(fixture: &ShellFixture, args: &[&str]) -> io::Result<String> {
    on_terminal_sized(fixture, args, COLUMNS)
}

/// Run `args` on a terminal of `columns` columns and return the screen once
/// the shell has left.
fn on_terminal_sized(fixture: &ShellFixture, args: &[&str], columns: u16) -> io::Result<String> {
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(args)
        .size(ROWS, columns)
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!(
        (status.exit_code(), status.signal()),
        (0, None),
        "{}",
        terminal.screen_text()
    );
    Ok(terminal.screen_text())
}

fn table(rows: &[&str]) -> String {
    rows.join("\n")
}

#[test]
fn a_record_literal_is_drawn_as_a_table_at_a_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "[{a: 1}, {a: 2}]"])?;
    assert_eq!(
        screen,
        table(&[
            "╭───╮",
            "│ a │",
            "├───┤",
            "│ 1 │",
            "│ 2 │",
            "╰───╯",
            "  2 records",
        ])
    );
    fixture.close()
}

/// The records a pipeline ends with are one table, whichever stage produced
/// them: the table is made where the statement's output is written.
#[test]
fn a_pipeline_of_records_is_drawn_as_one_table_at_a_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let screen = on_terminal(
        &fixture,
        &["--native", "-c", "let r = [{a: 1}, {a: 2}]; $r | map a"],
    )?;
    assert_eq!(
        screen,
        table(&[
            "╭───╮",
            "│ a │",
            "├───┤",
            "│ 1 │",
            "│ 2 │",
            "╰───╯",
            "  2 records",
        ])
    );
    fixture.close()
}

#[test]
fn a_nested_record_is_collapsed_in_its_cell_at_a_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "[{a: 1, b: {c: 2}}]"])?;
    assert_eq!(
        screen,
        table(&[
            "╭───┬───────────╮",
            "│ a │ b         │",
            "├───┼───────────┤",
            "│ 1 │ {1 field} │",
            "╰───┴───────────╯",
            "  1 record",
        ])
    );
    fixture.close()
}

#[test]
fn a_scalar_keeps_its_text_at_a_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "\"hi\"; 1 + 1"])?;
    assert_eq!(screen, "hi\n2");
    fixture.close()
}

/// A pipe reads the values themselves: the table is for a person, and nothing
/// in `-c` changes what a redirected shell has always written.
#[test]
fn a_pipe_gets_the_values_themselves() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let cases = [
        ("[{a: 1}]", "{\"a\":1}\n"),
        ("[{a: 1}, {a: 2}]", "{\"a\":1}\n{\"a\":2}\n"),
        ("\"hi\"", "hi\n"),
        ("1 + 1", "2\n"),
    ];
    for (script, expected) in cases {
        let output = run(&fixture, script)?;
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(output.capture.stdout, expected.as_bytes(), "{output:?}");
        assert!(output.capture.stderr.is_empty(), "{output:?}");
    }
    fixture.close()
}

/// Records travelling through a pipeline are values: only the statement's own
/// output is shown, and a stage that consumes them never sees a table.
#[test]
fn records_inside_a_pipeline_are_values_not_a_table() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let counted = run(&fixture, "let r = [{a: 1}, {a: 2}]; $r | count")?;
    assert_eq!(counted.status.code(), Some(0), "{counted:?}");
    assert_eq!(counted.capture.stdout, b"2\n", "{counted:?}");

    let encoded = run(&fixture, "let r = [{a: 1}, {a: 2}]; $r | @json")?;
    assert_eq!(encoded.status.code(), Some(0), "{encoded:?}");
    assert_eq!(
        encoded.capture.stdout, b"{\"a\":1}\n{\"a\":2}\n",
        "{encoded:?}"
    );
    fixture.close()
}

/// A shell running under the POSIX contract writes the bytes its command
/// wrote, even at a terminal: no shell rendering is applied.
#[test]
fn a_posix_shell_keeps_the_command_output_at_a_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("one.txt", b"")?;
    let screen = on_terminal(&fixture, &["--posix", "-c", "ls"])?;
    assert_eq!(screen, "one.txt");
    assert!(!screen.contains('╭'), "{screen}");
    fixture.close()
}

/// A workspace with two files and two directories, each holding a file, so a
/// listing has a grid, a summary and both operand shapes.
fn listing_fixture() -> io::Result<ShellFixture> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("alpha.txt", b"x")?;
    fixture.create_file("beta.txt", b"yy")?;
    fixture.create_file("one/a.txt", b"a")?;
    fixture.create_file("two/b.txt", b"b")?;
    Ok(fixture)
}

fn stdout_text(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stdout).into_owned()
}

/// `ls` at a terminal draws the grid of its records, then the summary; the
/// bytes are not JSON and no record table stands in for the listing.
#[test]
fn a_directory_listing_at_a_terminal_is_a_grid_and_a_summary() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls"])?;
    let lines: Vec<&str> = screen.lines().collect();
    assert_eq!(lines[0], "alpha.txt  beta.txt  one/  two/", "{screen}");
    assert_eq!(lines[1], "", "{screen}");
    assert!(
        lines[2].starts_with("2 directories · 2 files · "),
        "{screen}"
    );
    assert_eq!(lines.len(), 3, "{screen}");
    assert!(!screen.contains('{') && !screen.contains('╭'), "{screen}");
    fixture.close()
}

/// `ls -l` at a terminal is the long form the records carry: permissions,
/// links, ownership, a humanised size, the time and the name, with no `total`
/// line and no host `ls -l` bytes.
#[test]
fn a_long_listing_at_a_terminal_is_drawn_from_its_records() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls -l"])?;
    let lines: Vec<&str> = screen.lines().collect();
    assert_eq!(lines.len(), 6, "{screen}");
    assert!(lines[0].starts_with("-rw-------"), "{screen}");
    assert!(lines[0].contains("  1  "), "{screen}");
    assert!(lines[0].contains("  1B  "), "{screen}");
    assert!(lines[0].ends_with("  alpha.txt"), "{screen}");
    assert!(lines[2].starts_with("drwx------"), "{screen}");
    assert!(lines[2].ends_with("  one"), "{screen}");
    assert!(lines[4].is_empty(), "{screen}");
    assert!(
        lines[5].starts_with("2 directories · 2 files · "),
        "{screen}"
    );
    assert!(!screen.contains("total"), "{screen}");
    assert!(!screen.contains('╭'), "{screen}");
    fixture.close()
}

/// `-1` and `--format=single-column` ask a listing for one entry per line, and
/// the summary still follows it.
#[test]
fn one_entry_per_line_at_a_terminal_follows_the_listing_flags() -> io::Result<()> {
    let fixture = listing_fixture()?;
    for script in [
        "ls -1",
        "ls --format=single-column",
        "ls --format single-column",
    ] {
        let screen = on_terminal(&fixture, &["--native", "-c", script])?;
        let lines: Vec<&str> = screen.lines().collect();
        assert_eq!(
            &lines[..4],
            ["alpha.txt", "beta.txt", "one/", "two/"],
            "{script}: {screen}"
        );
        assert_eq!(lines[4], "", "{script}: {screen}");
        assert!(
            lines[5].starts_with("2 directories · 2 files · "),
            "{script}: {screen}"
        );
        assert_eq!(lines.len(), 6, "{script}: {screen}");
    }
    fixture.close()
}

/// A terminal that cannot draw gets no presentation, so `ls` writes the bytes
/// it writes elsewhere: a simple listing in columns fitted to the terminal, not
/// one entry per line and with no table glyphs. Piped, the same listing keeps
/// one entry per line.
#[test]
fn a_dumb_terminal_gets_columns_rather_than_one_entry_per_line() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "-c", "ls"])
        .env("TERM", "dumb")
        .size(ROWS, COLUMNS)
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    let screen = terminal.screen_text();
    assert_eq!((status.exit_code(), status.signal()), (0, None), "{screen}");
    assert_eq!(screen, "alpha.txt  beta.txt  one  two");
    for glyph in ['╭', '╮', '│', '─', '╰', '╯', '├', '└'] {
        assert!(!screen.contains(glyph), "{glyph}: {screen}");
    }

    let piped = fixture
        .command(shell_executable()?)
        .args(["--native", "-c", "ls"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(stdout_text(&piped), "alpha.txt\nbeta.txt\none\ntwo\n");
    fixture.close()
}

/// `-i` is not dropped at a person: the records carry the inode, `-i` asks for
/// one entry per line, and the inode is written before the name there and in
/// the long form.
#[test]
fn an_inode_listing_at_a_terminal_puts_the_inode_before_the_name() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let inode = |name: &str| -> io::Result<String> {
        Ok(std::fs::metadata(fixture.workspace().join(name))?
            .ino()
            .to_string())
    };

    let screen = on_terminal(&fixture, &["--native", "-c", "ls -i"])?;
    let lines: Vec<&str> = screen.lines().collect();
    let mut expected = Vec::new();
    for name in ["alpha.txt", "beta.txt", "one/", "two/"] {
        expected.push(format!("{} {name}", inode(name.trim_end_matches('/'))?));
    }
    let listed: Vec<String> = lines[..4].iter().map(|line| (*line).to_string()).collect();
    assert_eq!(listed, expected, "{screen}");
    assert_eq!(lines[4], "", "{screen}");
    assert!(
        lines[5].starts_with("2 directories · 2 files · "),
        "{screen}"
    );
    assert_eq!(lines.len(), 6, "{screen}");

    let long = on_terminal(&fixture, &["--native", "-c", "ls -il"])?;
    let first = long.lines().next().unwrap_or_default().trim_start();
    let alpha = inode("alpha.txt")?;
    assert!(first.starts_with(&alpha), "{long}");
    assert!(first[alpha.len()..].starts_with(" -rw-------"), "{long}");
    fixture.close()
}

/// Several operands are listed in the order they were given, each group under
/// the heading of its own operand: `one`'s entries come before `two`'s, and the
/// summary closes the whole listing once.
#[test]
fn several_operands_at_a_terminal_keep_their_order_under_headings() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls one two"])?;
    let lines: Vec<&str> = screen.lines().collect();
    assert_eq!(
        lines,
        ["one:", "a.txt", "", "two:", "b.txt", "", "2 files · 2B"],
        "{screen}"
    );
    let again = on_terminal(&fixture, &["--native", "-c", "ls one two"])?;
    assert_eq!(again, screen, "the order is the command line's, not a race");
    fixture.close()
}

/// An operand that cannot be read is reported while the ones after it are still
/// listed, and the failure is the command's status.
#[test]
fn an_unreadable_operand_is_reported_and_the_rest_are_still_listed() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "-c", "ls missing one"])
        .size(ROWS, COLUMNS)
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    let screen = terminal.screen_text();
    let listed = screen
        .find("a.txt")
        .expect("the readable operand is listed");
    let reported = screen
        .find("No such file or directory")
        .expect("the missing operand is reported");
    assert!(screen.contains("missing"), "{screen}");
    assert!(
        listed < reported,
        "the report follows the listing: {screen}"
    );
    assert_ne!(status.exit_code(), 0, "{screen}");
    fixture.close()
}

/// `--tree` shows the operand once as the root and then the walk indented by
/// how far below that root each entry was found: the shape of a tree, drawn
/// without the box glyphs the host's `ls` uses. Each directory's entries follow
/// it, before the next of its siblings.
#[test]
fn a_tree_listing_at_a_terminal_is_indented_without_glyphs() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls --tree"])?;
    let lines: Vec<&str> = screen.lines().collect();
    assert_eq!(
        &lines[..8],
        [
            ".",
            "alpha.txt",
            "beta.txt",
            "one/",
            "  one/a.txt",
            "two/",
            "  two/b.txt",
            ""
        ],
        "{screen}"
    );
    assert!(
        lines[8].starts_with("2 directories · 4 files · "),
        "{screen}"
    );
    assert_eq!(lines.len(), 9, "{screen}");
    for glyph in ['├', '└', '│', '─'] {
        assert!(!screen.contains(glyph), "{glyph}: {screen}");
    }
    fixture.close()
}

/// `-R` is the whole walk one entry per line, in the order the walk reads it,
/// its names relative to the operand, and one heading per operand when several
/// are given.
#[test]
fn a_recursive_listing_at_a_terminal_is_one_entry_per_line() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls -R"])?;
    let lines: Vec<&str> = screen.lines().collect();
    assert_eq!(
        &lines[..6],
        [
            "alpha.txt",
            "beta.txt",
            "one/",
            "one/a.txt",
            "two/",
            "two/b.txt"
        ],
        "{screen}"
    );
    assert_eq!(lines[6], "", "{screen}");
    assert!(
        lines[7].starts_with("2 directories · 4 files · "),
        "{screen}"
    );
    assert_eq!(lines.len(), 8, "{screen}");

    let operands = on_terminal(&fixture, &["--native", "-c", "ls -R one two"])?;
    let lines: Vec<&str> = operands.lines().collect();
    assert_eq!(
        lines,
        ["one:", "a.txt", "", "two:", "b.txt", "", "2 files · 2B"],
        "{operands}"
    );
    fixture.close()
}

/// A tree two levels deep beside a second directory: `a/{f, x/g}` and `b/h`.
/// The entries of `a` must come before `b`, and `g` is two levels below the
/// root while `h` is one, so the order and the indentation have to agree.
fn walk_fixture() -> io::Result<ShellFixture> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a/f", b"f")?;
    fixture.create_file("a/x/g", b"g")?;
    fixture.create_file("b/h", b"h")?;
    Ok(fixture)
}

/// The names a piped tree writes, without its root line and branch glyphs: the
/// order the walk found them in.
fn piped_tree_shape(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .map(|line| {
            line.trim_start_matches(|c: char| c == ' ' || "├└─│".contains(c))
                .trim_end_matches('/')
                .to_string()
        })
        .collect()
}

/// The names a tree listing at a terminal shows, indentation stripped.
fn person_tree_shape(screen: &str) -> Vec<String> {
    screen
        .lines()
        .skip(1)
        .take_while(|line| !line.is_empty())
        .map(|line| line.trim_start().trim_end_matches('/').to_string())
        .collect()
}

/// The walk reads each entry, then the entries of the directory it names,
/// before its next sibling: `a`, `a/f`, `a/x`, `a/x/g`, `b`, `b/h` — never a
/// level-2 entry before a level-0 one, and one indentation level per depth.
#[test]
fn a_tree_listing_reads_a_directory_before_its_next_sibling() -> io::Result<()> {
    let fixture = walk_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls --tree"])?;
    let lines: Vec<&str> = screen.lines().collect();
    assert_eq!(
        &lines[..8],
        [".", "a/", "  a/f", "  a/x/", "    a/x/g", "b/", "  b/h", ""],
        "{screen}"
    );
    assert!(
        lines[8].starts_with("3 directories · 3 files · "),
        "{screen}"
    );
    assert_eq!(lines.len(), 9, "{screen}");
    fixture.close()
}

/// `--tree --depth 1` shows the root's own entries and nothing below them, in
/// the shape the piped tree of the same depth has.
#[test]
fn a_tree_listing_descends_no_further_than_its_depth() -> io::Result<()> {
    let fixture = walk_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls --tree --depth 1"])?;
    let piped = run(&fixture, "ls --tree --depth 1")?;
    assert_eq!(piped.status.code(), Some(0), "{piped:?}");
    let piped_text = stdout_text(&piped);
    assert_eq!(
        person_tree_shape(&screen),
        piped_tree_shape(&piped_text),
        "{screen}\n{piped_text}"
    );
    let lines: Vec<&str> = screen.lines().collect();
    assert_eq!(&lines[..3], [".", "a/", "b/"], "{screen}");
    assert!(!screen.contains('g') && !screen.contains('f'), "{screen}");

    // The default depth is 20 levels; the direct renderer's cap is the same.
    let too_deep = run(&fixture, "ls --tree --depth 129")?;
    assert_eq!(too_deep.status.code(), Some(1), "{too_deep:?}");
    assert!(
        String::from_utf8_lossy(&too_deep.capture.stderr)
            .contains("tree depth exceeds the safe maximum of 128"),
        "{too_deep:?}"
    );
    fixture.close()
}

/// `-d` lists an operand itself, and `-R` does not change that: the operand is
/// printed once, with nothing below it.
#[test]
fn a_recursive_listing_of_directories_prints_each_operand_once() -> io::Result<()> {
    let fixture = walk_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls -Rd a"])?;
    assert_eq!(screen, "a/", "{screen}");

    let several = on_terminal(&fixture, &["--native", "-c", "ls -Rd a b"])?;
    let lines: Vec<&str> = several.lines().collect();
    assert_eq!(&lines[..2], ["a/", "b/"], "{several}");
    assert_eq!(lines[2], "", "{several}");
    assert!(lines[3].starts_with("2 directories · "), "{several}");
    assert_eq!(lines.len(), 4, "{several}");
    for below in ["f", "g", "h"] {
        assert!(!several.contains(below), "{below}: {several}");
    }
    fixture.close()
}

/// A link to a directory is an operand listed by its contents, as the direct
/// listing lists it: the terminal shows the same entries the pipe receives, and
/// only a long listing or `-d` describes the link itself.
#[test]
fn a_link_to_a_directory_operand_is_listed_by_its_contents() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("target/one.txt", b"1")?;
    fixture.create_file("target/two.txt", b"22")?;
    std::os::unix::fs::symlink(
        fixture.workspace().join("target"),
        fixture.workspace().join("link"),
    )?;

    let screen = on_terminal(&fixture, &["--native", "-c", "ls link"])?;
    assert_eq!(screen, "one.txt  two.txt\n\n2 files · 3B", "{screen}");

    let piped = run(&fixture, "ls link")?;
    assert_eq!(piped.status.code(), Some(0), "{piped:?}");
    assert_eq!(stdout_text(&piped), "one.txt\ntwo.txt\n", "{piped:?}");
    assert!(piped.capture.stderr.is_empty(), "{piped:?}");

    let long = on_terminal(&fixture, &["--native", "-c", "ls -l link"])?;
    assert_eq!(long.lines().count(), 1, "{long}");
    assert!(long.contains("link -> "), "{long}");
    let itself = on_terminal(&fixture, &["--native", "-c", "ls -dl link"])?;
    assert_eq!(itself, long, "{itself}");
    fixture.close()
}

/// `-a` adds `.` and `..` to the walk as entries of the directory it read; they
/// are listed and never descended into, so the tree stays the operand's.
#[test]
fn a_walk_lists_the_dot_entries_without_descending_into_them() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("dir/one.txt", b"1")?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls -a --tree dir"])?;
    let lines: Vec<&str> = screen.lines().collect();
    assert_eq!(&lines[..4], ["dir", "./", "../", "one.txt"], "{screen}");
    assert_eq!(lines[4], "", "{screen}");
    assert!(
        lines[5].starts_with("2 directories · 1 file · "),
        "{screen}"
    );
    assert_eq!(lines.len(), 6, "{screen}");
    fixture.close()
}

/// A redirection of standard error leaves standard output a person's: the grid
/// is still drawn, with no record table and nothing written to standard error.
#[test]
fn a_redirected_standard_error_keeps_the_listing_a_person_reads() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("dir/one.txt", b"1")?;
    fixture.create_file("dir/two.txt", b"22")?;
    for script in ["ls dir 2>/dev/null", "ls dir 2>&1"] {
        let screen = on_terminal(&fixture, &["--native", "-c", script])?;
        assert_eq!(
            screen, "one.txt  two.txt\n\n2 files · 3B",
            "{script}: {screen}"
        );
    }
    fixture.close()
}

/// A nested value is a marker that counts in the singular when it holds one
/// entry, and in the plural when it holds more.
#[test]
fn a_nested_marker_counts_in_the_singular() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let one = on_terminal(&fixture, &["--native", "-c", "[{a: 1, b: {c: 2}, d: [3]}]"])?;
    assert!(one.contains("{1 field}"), "{one}");
    assert!(one.contains("[1 item]"), "{one}");
    let more = on_terminal(
        &fixture,
        &["--native", "-c", "[{a: 1, b: {c: 2, e: 3}, d: [3, 4]}]"],
    )?;
    assert!(more.contains("{2 fields}"), "{more}");
    assert!(more.contains("[2 items]"), "{more}");
    fixture.close()
}

/// A pipe still receives what the host's `ls` writes for `--tree`, byte for
/// byte: what a person reads is drawn from records, and none of that reaches a
/// pipeline.
#[test]
fn a_piped_tree_listing_keeps_the_host_bytes() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let root = std::fs::canonicalize(fixture.workspace())?;
    let tree = format!(
        "{}\n├── alpha.txt\n├── beta.txt\n├── one\n│   └── a.txt\n└── two\n    └── b.txt\n",
        root.display()
    );
    let redirected = run(&fixture, "ls --tree")?;
    assert_eq!(redirected.status.code(), Some(0), "{redirected:?}");
    assert_eq!(stdout_text(&redirected), tree, "{redirected:?}");
    assert!(redirected.capture.stderr.is_empty(), "{redirected:?}");

    let piped = run(&fixture, "ls --tree | cat")?;
    assert_eq!(piped.status.code(), Some(0), "{piped:?}");
    assert_eq!(stdout_text(&piped), tree, "{piped:?}");
    fixture.close()
}

/// A pipe receives the listing's records: `map` projects them and `@json`
/// encodes them, and no table is drawn halfway through the pipeline.
#[test]
fn a_piped_listing_carries_its_records() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let mapped = run(&fixture, "ls | map name")?;
    assert_eq!(mapped.status.code(), Some(0), "{mapped:?}");
    assert_eq!(
        stdout_text(&mapped),
        "{\"name\":\"alpha.txt\"}\n{\"name\":\"beta.txt\"}\n{\"name\":\"one\"}\n{\"name\":\"two\"}\n"
    );
    assert!(mapped.capture.stderr.is_empty(), "{mapped:?}");

    let encoded = run(&fixture, "ls | @json")?;
    assert_eq!(encoded.status.code(), Some(0), "{encoded:?}");
    let text = stdout_text(&encoded);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    for (line, name) in lines.iter().zip(["alpha.txt", "beta.txt", "one", "two"]) {
        assert!(line.starts_with('{') && line.ends_with('}'), "{text}");
        assert!(line.contains(&format!("\"name\":\"{name}\"")), "{text}");
    }
    assert!(!text.contains('╭'), "{text}");
    fixture.close()
}

/// At a terminal the same projection is the generic record table, so the
/// listing presentation is taken away by `map` rather than drawn mid-pipeline.
#[test]
fn a_projected_listing_is_the_record_table_at_a_terminal() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls | map name"])?;
    assert!(screen.contains("│ name"), "{screen}");
    assert!(screen.contains("4 records"), "{screen}");
    assert!(screen.contains('╭'), "{screen}");
    fixture.close()
}

/// `du` at a terminal is the table of its records: every field, sizes
/// humanised, and the summary of what was measured.
#[test]
fn du_at_a_terminal_is_the_table_of_its_records() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let screen = on_terminal(&fixture, &["--native", "-c", "du"])?;
    let header = screen.lines().nth(1).unwrap_or_default();
    for field in ["path", "type", "size", "own", "files", "dirs"] {
        assert!(header.contains(field), "{field}: {screen}");
    }
    assert!(
        screen.contains("16.0K") || screen.contains("4.0K"),
        "{screen}"
    );
    assert!(screen.contains("│ ."), "{screen}");
    assert!(!screen.contains('{'), "{screen}");
    fixture.close()
}

/// `-k` and `-b` name the unit, so the table shows their byte counts rather
/// than humanising the unit away.
#[test]
fn du_named_units_stay_numbers_at_a_terminal() -> io::Result<()> {
    let fixture = listing_fixture()?;
    for script in ["du -k -s .", "du -b -s ."] {
        let screen = on_terminal(&fixture, &["--native", "-c", script])?;
        let row = screen
            .lines()
            .find(|line| line.starts_with("│ ."))
            .unwrap_or_default();
        let size = row.split('│').nth(3).unwrap_or_default().trim();
        assert!(
            !size.is_empty() && size.chars().all(|c| c.is_ascii_digit() || c == ','),
            "{script}: {screen}"
        );
    }
    fixture.close()
}

/// `df` at a terminal is the table of its records: every field name heads a
/// column, a size carries a unit and a percentage its sign.
#[test]
fn df_at_a_terminal_is_the_table_of_its_records() -> io::Result<()> {
    let fixture = listing_fixture()?;
    let screen = on_terminal_sized(&fixture, &["--native", "-c", "df ."], 400)?;
    let header = screen.lines().nth(1).unwrap_or_default();
    for field in [
        "filesystem",
        "mount",
        "type",
        "size",
        "used",
        "available",
        "use_percent",
        "inodes",
        "inodes_used",
        "inodes_free",
        "inode_percent",
        "read_only",
    ] {
        assert!(header.contains(field), "{field}: {screen}");
    }
    let rows: Vec<&str> = screen
        .lines()
        .filter(|line| line.starts_with('│'))
        .collect();
    assert_eq!(rows.len(), 2, "{screen}");
    assert!(rows[1].contains('%'), "{screen}");
    assert!(screen.contains("1 record"), "{screen}");
    assert!(!screen.contains('{'), "{screen}");
    fixture.close()
}

/// Without a terminal, `ls` keeps the bytes it has always written: the plain
/// and single-column listings, and the host's headings for several operands.
#[test]
fn a_redirected_listing_keeps_its_bytes() -> io::Result<()> {
    let fixture = listing_fixture()?;
    for script in ["ls", "ls -1"] {
        let output = run(&fixture, script)?;
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(
            output.capture.stdout, b"alpha.txt\nbeta.txt\none\ntwo\n",
            "{script}: {output:?}"
        );
        assert!(output.capture.stderr.is_empty(), "{output:?}");
    }
    let operands = run(&fixture, "ls one two")?;
    assert_eq!(operands.status.code(), Some(0), "{operands:?}");
    assert_eq!(
        operands.capture.stdout, b"one:\na.txt\n\ntwo:\nb.txt\n",
        "{operands:?}"
    );
    assert!(operands.capture.stderr.is_empty(), "{operands:?}");
    fixture.close()
}

/// Without a terminal, `du` and `df` keep the text they have always written:
/// `size<TAB>path` lines and the aligned table. Sizes depend on the file
/// system, so their shape is pinned rather than their numbers.
#[test]
fn redirected_du_and_df_keep_their_text() -> io::Result<()> {
    let fixture = listing_fixture()?;

    let du = run(&fixture, "du -s .")?;
    assert_eq!(du.status.code(), Some(0), "{du:?}");
    let text = stdout_text(&du);
    let (size, path) = text
        .trim_end()
        .split_once('\t')
        .expect("du writes SIZE<TAB>PATH");
    assert!(size.parse::<u64>().is_ok(), "{text}");
    assert_eq!(path, ".");
    assert!(du.capture.stderr.is_empty(), "{du:?}");

    let df = run(&fixture, "df .")?;
    assert_eq!(df.status.code(), Some(0), "{df:?}");
    let text = stdout_text(&df);
    let mut lines = text.lines();
    let header = lines.next().expect("df writes a header");
    for column in [
        "Filesystem",
        "1K-blocks",
        "Used",
        "Avail",
        "Use%",
        "Mounted on",
    ] {
        assert!(header.contains(column), "{column}: {text}");
    }
    let row = lines.next().expect("df writes a row");
    assert!(row.contains('%'), "{text}");
    assert_eq!(lines.count(), 0, "{text}");
    assert!(df.capture.stderr.is_empty(), "{df:?}");
    fixture.close()
}

/// `count` empty files in the fixture's directory, named so a listing orders
/// them as they were created.
fn many_files(fixture: &ShellFixture, count: usize) -> io::Result<()> {
    for index in 0..count {
        fixture.create_file(format!("file{index:03}.txt"), b"")?;
    }
    Ok(())
}

/// Run `args` on a terminal of `rows` by `columns` and return the screen and
/// the text the shell wrote to it, escapes stripped. The terminal keeps only
/// its last page, so anything earlier is read from the written stream.
fn on_terminal_stream(
    fixture: &ShellFixture,
    args: &[&str],
    rows: u16,
    columns: u16,
) -> io::Result<(String, String)> {
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(args)
        .size(rows, columns)
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!(
        (status.exit_code(), status.signal()),
        (0, None),
        "{}",
        terminal.screen_text()
    );
    let stream = strip(&String::from_utf8_lossy(&terminal.raw_output()));
    Ok((terminal.screen_text(), stream))
}

/// A table taller than the terminal repeats its header, so a screenful of a
/// long table always carries the field names; the last section and a late row
/// are what the terminal still shows.
#[test]
fn a_long_table_at_a_terminal_repeats_its_header() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    many_files(&fixture, 60)?;
    let (screen, stream) = on_terminal_stream(
        &fixture,
        &["--native", "-c", "ls | map name size"],
        SHORT_ROWS,
        COLUMNS,
    )?;
    assert_eq!(stream.matches("│ name").count(), 3, "{stream}");
    assert!(screen.contains("│ name"), "{screen}");
    assert!(screen.contains("file059.txt"), "{screen}");
    fixture.close()
}

/// The same pipeline typed into the shell is paged at a terminal, and its last
/// page carries a repeated header above the rows it shows.
#[test]
fn a_long_table_in_the_repl_repeats_its_header() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    many_files(&fixture, 60)?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .size(SHORT_ROWS, COLUMNS)
        .spawn()?;
    terminal.wait_for_text("fshell-specification", TIMEOUT)?;
    terminal.send_line("ls | map name size")?;
    terminal.wait_for_text("file000.txt", TIMEOUT)?;
    terminal.send_text("G")?;
    terminal.wait_for_text("file059.txt", TIMEOUT)?;
    let screen = terminal.screen_text();
    assert!(
        !screen.contains('╭'),
        "the last page, not the first: {screen}"
    );
    assert!(screen.contains("│ name"), "a repeated header: {screen}");
    assert!(screen.contains("file059.txt"), "{screen}");
    assert!(screen.contains('╰'), "{screen}");
    fixture.close()
}

/// At a narrow terminal every written line fits the columns it was given, the
/// cell ends in the ellipsis, and the frame still closes.
#[test]
fn a_narrow_table_at_a_terminal_fits_its_columns() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = "[{name: \"a cell far wider than the table it is drawn in\"}]";
    let (screen, stream) = on_terminal_stream(&fixture, &["--native", "-c", script], ROWS, 20)?;
    for line in stream.lines() {
        assert!(
            line.trim_end_matches('\r').chars().count() <= 20,
            "{line:?} is wider than 20 columns"
        );
    }
    for line in screen
        .lines()
        .filter(|line| line.starts_with(['╭', '│', '├', '╰']))
    {
        assert_eq!(line.chars().count(), 20, "{screen}");
    }
    assert!(screen.starts_with('╭'), "{screen}");
    assert!(screen.contains('╰'), "{screen}");
    assert!(screen.contains('…'), "{screen}");
    fixture.close()
}

/// A timestamp cell reads as how long ago it was, and a nested list or record
/// is a marker rather than its JSON.
/// `--group-directories-first` is drawn as the directories' grid, a blank
/// line, then the files' grid, with the summary once at the end.
#[test]
fn a_directories_first_listing_is_two_grids_at_a_terminal() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("dir/a.txt", b"a")?;
    fixture.create_file("b.txt", b"bb")?;
    fixture.create_file("c.txt", b"ccc")?;
    let screen = on_terminal(
        &fixture,
        &["--native", "-c", "ls --group-directories-first"],
    )?;
    let lines: Vec<&str> = screen.lines().collect();
    let directory = lines
        .iter()
        .position(|line| line.contains("dir/"))
        .expect("the directory grid");
    let blank = lines
        .iter()
        .position(|line| line.is_empty())
        .expect("the blank line between the grids");
    let file = lines
        .iter()
        .position(|line| line.contains("b.txt"))
        .expect("the file grid");
    assert!(directory < blank && blank < file, "{screen}");
    assert!(screen.contains("1 directory · 2 files"), "{screen}");
    fixture.close()
}

#[test]
fn timestamps_and_nested_values_read_as_a_person_reads_them() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("one.txt", b"")?;
    let screen = on_terminal(&fixture, &["--native", "-c", "ls | map name last_modified"])?;
    assert!(screen.contains("│ name"), "{screen}");
    assert!(screen.contains("just now"), "{screen}");

    let nested = on_terminal(
        &fixture,
        &["--native", "-c", "[{a: 1, b: {c: 2}, d: [3, 4]}]"],
    )?;
    assert!(nested.contains("{1 field}"), "{nested}");
    assert!(nested.contains("[2 items]"), "{nested}");
    assert!(!nested.contains("\"c\""), "{nested}");
    fixture.close()
}

/// The same records through a pipe stay the bytes they have always been: one
/// JSON line per record, with no header, no relative time and no box.
#[test]
fn a_long_table_through_a_pipe_keeps_its_bytes() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    many_files(&fixture, 60)?;
    let output = run(&fixture, "ls | map name size")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let expected: String = (0..60)
        .map(|index| format!("{{\"name\":\"file{index:03}.txt\",\"size\":0}}\n"))
        .collect();
    assert_eq!(stdout_text(&output), expected, "{output:?}");
    assert!(output.capture.stderr.is_empty(), "{output:?}");

    let timestamps = run(&fixture, "ls | map name last_modified")?;
    assert_eq!(timestamps.status.code(), Some(0), "{timestamps:?}");
    let text = stdout_text(&timestamps);
    assert_eq!(text.lines().count(), 60, "{text}");
    assert!(
        !text.contains("ago") && !text.contains("just now"),
        "{text}"
    );
    for line in text.lines() {
        assert!(line.contains("\"last_modified\":\"2"), "{text}");
        assert!(line.contains('T'), "{text}");
    }
    assert!(timestamps.capture.stderr.is_empty(), "{timestamps:?}");
    fixture.close()
}

/// The table `chart` draws for [`CHART_INPUT`], whatever the output width.
const CHART_TABLE: &str = concat!(
    "CATEGORY        VALUE    PERCENT   DISTRIBUTION\n",
    "─────────────────────────────────────────────────────\n",
    "bob                 2      66.7%   ████████████████\n",
    "alice               1      33.3%   ████████\n",
);

/// Two records of two users, bound so a pipeline can read them.
const CHART_INPUT: &str = r#"let rows = [{user: "alice", cpu: 1}, {user: "bob", cpu: 2}]; $rows | chart --by user --val cpu"#;

/// A chart is data where no person reads it: no SGR sequence reaches a pipe,
/// whichever chart type is drawn.
#[test]
fn chart_writes_no_escape_to_a_pipe() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (chart_type, exact) in [
        ("bar", None),
        ("table", Some(CHART_TABLE)),
        ("histogram", None),
    ] {
        let output = run(&fixture, &format!("{CHART_INPUT} --type {chart_type}"))?;
        assert_eq!(output.status.code(), Some(0), "{chart_type}: {output:?}");
        assert!(
            !output.capture.stdout.contains(&0x1b),
            "{chart_type}: an escape reached the pipe: {:?}",
            stdout_text(&output)
        );
        if let Some(exact) = exact {
            assert_eq!(
                output.capture.stdout,
                format!("{exact}\n").as_bytes(),
                "{chart_type}"
            );
        }
        assert!(output.capture.stderr.is_empty(), "{chart_type}: {output:?}");
    }
    fixture.close()
}

/// The terminal is what colour is for: a file the same statement redirects to
/// receives the chart without it.
#[test]
fn chart_redirected_to_a_file_from_a_terminal_is_plain() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = format!("{CHART_INPUT} --type table > chart.txt");
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "-c", &script])
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!(
        (status.exit_code(), status.signal()),
        (0, None),
        "{}",
        terminal.screen_text()
    );
    assert_eq!(
        fixture.read_file("chart.txt")?,
        CHART_TABLE.as_bytes(),
        "the redirected file carries the plain chart"
    );
    fixture.close()
}

/// `--no-color` turns the chart plain even where a person reads it.
#[test]
fn a_terminal_with_colour_disabled_gets_a_plain_chart() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = format!("{CHART_INPUT} --type table");
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "--no-color", "-c", &script])
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!(
        (status.exit_code(), status.signal()),
        (0, None),
        "{}",
        terminal.screen_text()
    );
    let raw = without_carriage_returns(terminal.raw_output());
    assert_eq!(
        String::from_utf8(raw).expect("the chart is UTF-8"),
        format!("{CHART_TABLE}\n")
    );
    fixture.close()
}

/// A terminal with colour left to decide for itself gets the coloured chart,
/// and the escapes are the only difference from the plain one.
#[test]
fn a_terminal_with_colour_enabled_gets_a_coloured_chart() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = format!("{CHART_INPUT} --type table");
    let terminal = fixture
        .terminal(shell_executable()?)
        .args(["--native", "-c", &script])
        .spawn()?;
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!(
        (status.exit_code(), status.signal()),
        (0, None),
        "{}",
        terminal.screen_text()
    );
    let raw = without_carriage_returns(terminal.raw_output());
    let text = String::from_utf8(raw.clone()).expect("the chart is UTF-8");
    assert!(
        text.contains("\x1b["),
        "the chart at a terminal carries SGR: {text:?}"
    );
    assert_eq!(
        strip(&text),
        format!("{CHART_TABLE}\n"),
        "the escapes change nothing but colour"
    );
    fixture.close()
}

fn without_carriage_returns(bytes: Vec<u8>) -> Vec<u8> {
    bytes.into_iter().filter(|byte| *byte != b'\r').collect()
}
