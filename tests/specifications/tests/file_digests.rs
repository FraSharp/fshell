//! `hash FILE...` digests each file's bytes into a `path`/`_hash` record,
//! reports a file it cannot read and digests the rest, and leaves streams to
//! the `hash` stage.

use fshell_hash::hex::encode;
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

fn files() -> io::Result<ShellFixture> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.txt", b"hello")?;
    fixture.create_file("b.bin", &[0, 159, 146, 150])?;
    Ok(fixture)
}

fn record(path: &str, digest: &[u8]) -> String {
    format!("{{\"path\":\"{path}\",\"_hash\":\"{}\"}}\n", encode(digest))
}

#[test]
fn each_file_is_one_record_of_its_bytes_digest() -> io::Result<()> {
    let fixture = files()?;
    let output = run(&fixture, "hash a.txt b.bin")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        record("a.txt", &fshell_hash::fhash256(b"hello"))
            + &record("b.bin", &fshell_hash::fhash256(&[0, 159, 146, 150]))
    );
    assert_eq!(output.capture.stderr, b"");
    fixture.close()
}

#[test]
fn the_algorithm_and_output_length_match_the_stage() -> io::Result<()> {
    let fixture = files()?;
    let output = run(&fixture, "hash -a 512 a.txt; hash -a xof -o 8 a.txt")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        record("a.txt", &fshell_hash::fhash512(b"hello"))
            + &record("a.txt", &fshell_hash::fhash_xof(b"hello", 8))
    );
    fixture.close()
}

#[test]
fn an_unreadable_file_is_reported_and_the_rest_still_digested() -> io::Result<()> {
    let fixture = files()?;
    let output = run(&fixture, "hash missing.txt a.txt")?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        record("a.txt", &fshell_hash::fhash256(b"hello"))
    );
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        "<command-line>:1:1: error[FSH-IO-001]: hash: missing.txt: No such file or directory\n"
    );
    fixture.close()
}

#[test]
fn a_length_without_xof_and_no_file_are_refused() -> io::Result<()> {
    let fixture = files()?;
    for (script, stderr) in [
        (
            "hash -o 8 a.txt",
            "<command-line>:1:1: error[FSH-BLT-002]: hash: `--length` sets the output of `-a xof` only\n",
        ),
        (
            "hash",
            "<command-line>:1:1: error[FSH-BLT-003]: hash: missing operand FILE\n  help: usage: hash [OPTION]... FILE...\n",
        ),
    ] {
        let output = run(&fixture, script)?;
        assert_eq!(output.status.code(), Some(2), "{script}: {output:?}");
        assert_eq!(output.capture.stdout, b"", "{script}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stderr),
            stderr,
            "{script}"
        );
    }
    fixture.close()
}
