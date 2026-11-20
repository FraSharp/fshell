//! `explain` describes an error code, and lists every code as a stream of
//! records a pipeline can filter. `fsh --explain` answers without running
//! anything.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;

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

fn stdout(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stdout).into_owned()
}

fn stderr(output: &ProcessOutput) -> String {
    String::from_utf8_lossy(&output.capture.stderr).into_owned()
}

#[test]
fn a_code_is_explained_by_name() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "explain FSH-TYPE-001")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout(&output),
        "TypeError: FSH-TYPE-001\n  \
         types, error, engine\n\n  \
         Operands or arguments have incompatible data types.\n\n  \
         related: TypeConstraintError (FSH-TYPE-003)\n  \
         docs: https://github.com/FraSharp/fshell/blob/HEAD/docs/ERRORS.md#fsh-type-001\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn the_last_error_is_explained_with_its_source() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "try { let r = 1 / 0 } catch |e| { }; explain")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("this: division by zero\n"), "{text}");
    assert!(text.contains("at: <command-line>:1:15\n"), "{text}");
    fixture.close()
}

#[test]
fn with_no_error_the_answer_says_so() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "explain")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "No error has occurred in this session.\n");
    fixture.close()
}

#[test]
fn a_retired_code_names_its_reason_and_replacement() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "explain FSH-RT-001")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout(&output),
        "LockPoisoned: FSH-RT-001\n  \
         retired\n\n  \
         the shell uses locks that cannot be poisoned\n  \
         replacement: InternalError (FSH-INT-001)\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_retired_code_without_a_replacement_says_so() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "explain FSH-EXEC-004")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout(&output),
        "ConditionFalse: FSH-EXEC-004\n  \
         retired\n\n  \
         a false condition is flow, not a diagnostic: it leaves status 1 with no report\n  \
         replacement: none\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn an_unknown_code_is_an_invalid_argument_failure() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "explain NOPE")?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(stdout(&output), "", "{output:?}");
    let text = stderr(&output);
    assert!(
        text.contains("error[FSH-BLT-002]: explain: unknown error code 'NOPE'"),
        "{text}"
    );
    assert!(
        text.contains("retired codes are listed there too"),
        "{text}"
    );
    fixture.close()
}

#[test]
fn the_code_list_is_one_complete_record_for_every_live_code() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        "explain --list | count; \
         explain --list | filter code == \"FSH-TYPE-001\" | @json; \
         explain --list | filter code == \"FSH-NET-001\" | count",
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let expected = live_code_count();
    let text = stdout(&output);
    let mut lines = text.lines();
    assert_eq!(
        lines.next().map(str::parse::<usize>),
        Some(Ok(expected)),
        "{text}"
    );
    let record: serde_json::Value =
        serde_json::from_str(lines.next().expect("the record line")).expect("valid JSON");
    assert_eq!(record["code"], "FSH-TYPE-001");
    assert_eq!(record["name"], "TypeError");
    assert_eq!(record["category"], "types");
    assert_eq!(record["severity"], "error");
    assert_eq!(record["class"], "engine");
    assert_eq!(record["status"], serde_json::Value::Null);
    assert_eq!(
        record["description"],
        "Operands or arguments have incompatible data types."
    );
    assert_eq!(record["aliases"], serde_json::json!([]));
    assert_eq!(
        record["related"],
        serde_json::json!(["FSH-TYPE-003"]),
        "{record}"
    );
    assert_eq!(
        record["docs_url"],
        "https://github.com/FraSharp/fshell/blob/HEAD/docs/ERRORS.md#fsh-type-001"
    );
    assert_eq!(lines.next(), Some("0"), "{text}");
    fixture.close()
}

/// The live section of the generated index is the only list of codes.
fn live_code_count() -> usize {
    let index = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/ERRORS.md"));
    index
        .split("## Retired codes")
        .next()
        .expect("live section")
        .lines()
        .filter(|line| line.starts_with("## FSH-"))
        .count()
}

#[test]
fn the_cli_explains_a_code_without_running_anything() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--explain", "FSH-TYPE-001"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout(&output),
        stdout(&run(&fixture, "explain FSH-TYPE-001")?),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn the_cli_refuses_to_explain_and_run() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for arguments in [
        vec!["--explain", "FSH-TYPE-001", "-c", "true"],
        vec!["--explain", "FSH-TYPE-001", "build.fsh"],
    ] {
        let output = command(&fixture)?
            .args(&arguments)
            .run()
            .map_err(io::Error::other)?;
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert_eq!(output.capture.stdout, b"", "{arguments:?}: {output:?}");
        assert!(
            stderr(&output).contains("--explain explains a code and runs nothing"),
            "{arguments:?}: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn the_cli_explains_a_retired_code_and_refuses_an_unknown_one() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let retired = command(&fixture)?
        .args(["--explain", "FSH-RT-001"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(retired.status.code(), Some(0), "{retired:?}");
    assert!(stdout(&retired).contains("replacement: InternalError (FSH-INT-001)"));
    let unknown = command(&fixture)?
        .args(["--explain", "NOPE"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(unknown.status.code(), Some(2), "{unknown:?}");
    assert_eq!(unknown.capture.stdout, b"", "{unknown:?}");
    assert!(stderr(&unknown).contains("unknown error code 'NOPE'"));
    fixture.close()
}
