//! Disk usage and filesystem space: what `du` and `df` report, as terminal
//! output and as pipeline records.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use serde_json::Value;
use std::io;
use std::process::ExitStatus;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn run(fixture: &ShellFixture, script: &str) -> io::Result<ProcessOutput> {
    command(fixture)?
        .args(["--native", "-c", script])
        .run()
        .map_err(io::Error::other)
}

fn status(output: &ProcessOutput) -> ExitStatus {
    output.status
}

fn stdout(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stdout).into_owned()
}

fn stderr(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stderr).into_owned()
}

/// One JSON record per line, as a piped query builtin emits them.
fn records(output: &ProcessOutput) -> Vec<Value> {
    stdout(output)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .expect("a piped query builtin emits one JSON record per line")
        })
        .collect()
}

fn size_of(record: &Value) -> u64 {
    record["size"]
        .as_u64()
        .expect("a du record has an integer size")
}

fn block_size(output: &ProcessOutput) -> u64 {
    stdout(output)
        .trim_end()
        .split('\t')
        .next()
        .and_then(|size| size.parse().ok())
        .expect("du prints a block count and a tab before the path")
}

#[test]
fn du_summarizes_a_path_in_blocks() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.txt", &[b'a'; 1500])?;
    let output = run(&fixture, "du -s a.txt")?;
    let summary = fixture.close();
    assert!(status(&output).success(), "{output:?}");
    let line = stdout(&output);
    let (blocks, path) = line
        .trim_end()
        .split_once('\t')
        .expect("du prints a size and a tab before the path");
    assert_eq!(path, "a.txt", "the path keeps the spelling it was given");
    let blocks: u64 = blocks.parse().expect("du prints a block count");
    assert!(blocks >= 1, "1500 bytes occupies at least one KiB block");
    assert!(stderr(&output).is_empty(), "{}", stderr(&output));
    summary
}

#[test]
fn du_reports_records_with_the_bytes_the_files_hold() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.txt", &[b'a'; 1000])?;
    fixture.create_file("b.txt", &[b'b'; 2000])?;
    let output = run(&fixture, "du -b -a | sort path")?;
    assert!(status(&output).success(), "{output:?}");
    let records = records(&output);
    let files: Vec<&Value> = records
        .iter()
        .filter(|record| record["type"] == "file")
        .collect();
    assert_eq!(files.len(), 2, "{records:?}");
    assert_eq!(size_of(files[0]), 1000);
    assert_eq!(size_of(files[1]), 2000);

    let root = records
        .iter()
        .find(|record| record["path"] == ".")
        .expect("du reports the root it measured");
    let own: u64 = records.iter().map(size_of).sum::<u64>()
        - records
            .iter()
            .filter(|record| record["type"] == "dir")
            .map(size_of)
            .sum::<u64>();
    assert_eq!(own, 3000, "every file contributes exactly once");
    assert!(size_of(root) >= 3000);
    fixture.close()
}

#[test]
fn du_counts_a_multiply_linked_file_once() -> io::Result<()> {
    let linked = ShellFixture::new()?;
    linked.create_file("a.txt", &[b'a'; 1000])?;
    std::fs::hard_link(
        linked.workspace().join("a.txt"),
        linked.workspace().join("a-link.txt"),
    )?;
    let files = records(&run(&linked, "du -b -a | filter type == \"file\"")?);
    assert_eq!(
        files.len(),
        2,
        "both directory entries are records: {files:?}"
    );
    let counted: u64 = files.iter().map(size_of).sum();
    assert_eq!(
        counted, 1000,
        "the shared inode contributes its bytes once: {files:?}"
    );
    linked.close()
}

#[test]
fn du_keeps_measuring_after_a_path_it_cannot_read() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.txt", &[b'a'; 100])?;
    let output = run(&fixture, "du -s absent a.txt")?;
    assert_eq!(status(&output).code(), Some(1), "{output:?}");
    let reported = stderr(&output);
    assert!(reported.contains("absent"), "{reported}");
    assert!(
        stdout(&output).contains("a.txt"),
        "the readable path is still measured: {:?}",
        stdout(&output)
    );
    fixture.close()
}

#[test]
fn du_excludes_matching_names_anywhere_below_the_root() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("keep.txt", &[b'k'; 1000])?;
    fixture.create_directory("node_modules")?;
    fixture.create_file("node_modules/vendor.js", &[b'v'; 400_000])?;
    let unfiltered = block_size(&run(&fixture, "du -b -s .")?);
    let filtered = block_size(&run(&fixture, "du -b -s --exclude node_modules .")?);
    assert!(
        unfiltered - filtered >= 400_000,
        "the excluded file leaves the total: {unfiltered} - {filtered}"
    );

    let records = records(&run(
        &fixture,
        "du -b -a --exclude node_modules | limit 100",
    )?);
    assert!(
        records.iter().all(|record| !record["path"]
            .as_str()
            .unwrap_or("")
            .contains("node_modules")),
        "no excluded entry is reported: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record["path"].as_str().unwrap_or("").ends_with("keep.txt")),
        "the rest of the tree is still measured: {records:?}"
    );
    fixture.close()
}

#[test]
fn du_records_flow_through_pipeline_stages() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("small.txt", &[b's'; 10])?;
    fixture.create_directory("big")?;
    fixture.create_file("big/large.bin", &[b'l'; 500_000])?;
    let output = run(&fixture, "du -b | sort size desc | limit 1 | map path size")?;
    assert!(status(&output).success(), "{output:?}");
    let records = records(&output);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["path"], ".");
    assert!(
        records[0]["size"].as_u64().unwrap_or(0) >= 500_000,
        "{:?}",
        records[0]
    );
    fixture.close()
}

#[test]
fn df_lists_a_filesystem_with_an_aligned_table() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "df .")?;
    assert!(status(&output).success(), "{output:?}");
    let text = stdout(&output);
    let mut lines = text.lines();
    let header = lines.next().unwrap_or_default();
    assert!(header.starts_with("Filesystem"), "{header:?}");
    assert!(header.contains("Mounted on"), "{header:?}");
    let row = lines.next().expect("df lists a filesystem row");
    assert!(row.split_whitespace().count() >= 5, "{row:?}");
    assert!(stderr(&output).is_empty(), "{}", stderr(&output));
    fixture.close()
}

#[test]
fn df_records_carry_every_field() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "df . | limit 1")?;
    assert!(status(&output).success(), "{output:?}");
    let records = records(&output);
    assert_eq!(records.len(), 1);
    let record = &records[0];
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
        assert!(record.get(field).is_some(), "missing {field}: {record}");
    }
    let percent = record["use_percent"].as_u64().unwrap_or(101);
    assert!(percent <= 100, "{record}");
    assert!(
        record["used"].as_u64().unwrap_or(0) <= record["size"].as_u64().unwrap_or(0),
        "{record}"
    );
    fixture.close()
}

#[test]
fn df_fails_on_a_path_that_does_not_exist() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "df absent-path")?;
    assert_eq!(status(&output).code(), Some(1), "{output:?}");
    assert!(
        stderr(&output).contains("absent-path"),
        "{}",
        stderr(&output)
    );
    fixture.close()
}

#[test]
fn an_unimplemented_df_option_reaches_the_utility_on_path() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // `-B` is a block-size option of coreutils df and is not part of the
    // builtin's grammar, so the invocation belongs to the utility rather than
    // failing inside the shell.
    let output = run(&fixture, "df -B1M .")?;
    assert!(
        !stderr(&output).contains("unsupported option"),
        "the builtin must hand this invocation over: {}",
        stderr(&output)
    );
    fixture.close()
}
