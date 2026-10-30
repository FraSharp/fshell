//! Stubbed smoke coverage for complex shell commands.
//!
//! `cargo`, `python3`, nested `fsh`, `bash`, `emit` and `argvdump` are recording
//! stubs first on PATH. Each command must complete without parse errors, panics
//! or hangs, and must reach an expected stub.

#![expect(clippy::panic, reason = "malformed fixtures fail the test")]

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CASE_SOURCE: &str = include_str!("../../fixtures/complex-commands.txt");
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Auto,
    Native,
    Posix,
}

struct Case {
    id: String,
    mode: Mode,
    script: String,
    expects_stub: bool,
}

fn parse_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let mut current: Option<Case> = None;
    for line in CASE_SOURCE.lines() {
        if let Some(header) = line.strip_prefix("===== case: ") {
            if let Some(case) = current.take() {
                cases.push(finish_case(case));
            }
            let mut fields = header.split_whitespace();
            let id = fields.next().expect("case id").to_string();
            let mode = match fields.next().and_then(|field| field.strip_prefix("mode:")) {
                Some("auto") => Mode::Auto,
                Some("native") => Mode::Native,
                Some("posix") => Mode::Posix,
                other => panic!("{id}: unknown mode {other:?}"),
            };
            current = Some(Case {
                id,
                mode,
                script: String::new(),
                expects_stub: false,
            });
        } else if let Some(case) = current.as_mut() {
            case.script.push_str(line);
            case.script.push('\n');
        }
    }
    if let Some(case) = current {
        cases.push(finish_case(case));
    }
    cases
}

fn finish_case(mut case: Case) -> Case {
    case.script = case.script.trim_end().to_string();
    case.expects_stub = case.id.starts_with("commands/")
        && ["cargo", "python3", "bash", "fsh", "emit", "argvdump"]
            .iter()
            .any(|word| contains_word(&case.script, word));
    case
}

fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(offset, _)| {
        let before = text[..offset].chars().next_back();
        let after = text[offset + word.len()..].chars().next();
        before.is_none_or(|c| !c.is_alphanumeric() && c != '_')
            && after.is_none_or(|c| !c.is_alphanumeric() && c != '_')
    })
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

fn write_stub(path: &Path, body: &str, log: &Path, name: &str) -> io::Result<()> {
    let log = shell_quote(log);
    let script = body.replace("@LOG@", &log).replace("@NAME@", name);
    fs::write(path, script)?;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)
}

fn stubs(workspace: &Path, log: &Path) -> io::Result<PathBuf> {
    let directory = workspace.join("stubs");
    fs::create_dir_all(&directory)?;

    write_stub(
        &directory.join("cargo"),
        r#"#!/bin/sh
printf '%s\n' "cargo $*" >> @LOG@
case "$1" in
  test) printf '%s\n' 'test result: ok. 0 passed; 0 failed; 0 ignored' ;;
  fmt|build|clippy|nextest|metadata) ;;
esac
exit 0
"#,
        log,
        "cargo",
    )?;
    write_stub(
        &directory.join("python3"),
        r#"#!/bin/sh
printf '%s\n' "python3 $*" >> @LOG@
for argument in "$@"; do
  [ "$argument" = "-c" ] && exit 0
done
cat >/dev/null
exit 0
"#,
        log,
        "python3",
    )?;
    write_stub(
        &directory.join("fsh"),
        r#"#!/bin/sh
printf '%s\n' "fsh $*" >> @LOG@
printf 'STUB_FSH\n'
exit 0
"#,
        log,
        "fsh",
    )?;
    write_stub(
        &directory.join("bash"),
        r#"#!/bin/sh
printf '%s\n' "bash $*" >> @LOG@
printf 'STUB_BASH\n'
exit 0
"#,
        log,
        "bash",
    )?;
    write_stub(
        &directory.join("argvdump"),
        r#"#!/bin/sh
printf '%s\n' "argvdump $*" >> @LOG@
printf 'argc=%s\n' "$#"
exit 0
"#,
        log,
        "argvdump",
    )?;
    write_stub(
        &directory.join("emit"),
        r#"#!/bin/sh
printf '%s\n' "emit $*" >> @LOG@
while [ "$#" -gt 0 ]; do
  case "$1" in
    --stdout) shift; [ "$#" -gt 0 ] && printf '%s\n' "$1" ;;
    --stderr) shift; [ "$#" -gt 0 ] && printf '%s\n' "$1" >&2 ;;
    --exit) shift; exit "${1:-0}" ;;
  esac
  shift
done
exit 0
"#,
        log,
        "emit",
    )?;
    Ok(directory)
}

fn rewrite(script: &str, workspace: &Path, stub_directory: &Path) -> String {
    let stub = |name: &str| stub_directory.join(name).to_string_lossy().into_owned();
    script
        .replace("target/debug/argvdump", &stub("argvdump"))
        .replace("target/debug/emit", &stub("emit"))
        .replace("target/debug/fsh", &stub("fsh"))
        .replace(
            "cd /Users/francesco/dev/fshell-public",
            &format!("cd {}", shell_quote(workspace)),
        )
}

fn run_case(
    executable: &Path,
    fixture: &ShellFixture,
    stub_directory: &Path,
    log: &Path,
    case: &Case,
) -> io::Result<()> {
    let _ = fs::remove_file(log);
    let script = if case.mode == Mode::Auto {
        rewrite(&case.script, &fixture.workspace(), stub_directory)
    } else {
        case.script.clone()
    };

    let mut command = Command::new(executable);
    command
        .args(["--no-color", "--no-dym"])
        .args(match case.mode {
            Mode::Auto => Vec::new(),
            Mode::Native => vec!["--native"],
            Mode::Posix => vec!["--posix"],
        })
        .args(["-c", &script])
        .current_dir(fixture.workspace())
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", stub_directory.display()),
        )
        .env("HOME", fixture.home())
        .env("TMPDIR", fixture.temporary())
        .env("FSH_TEST_ENV", "1")
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8")
        .env("TERM", "dumb")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .map_err(|error| io::Error::other(format!("{}: failed to spawn fsh: {error}", case.id)))?;
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(format!(
                "{}: timed out after {:?}",
                case.id, TIMEOUT
            )));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}");

    for marker in [
        "FSH-PARSE",
        "ParsingNear",
        "Unexpected end of input",
        "pipeline stage task failed",
        "panicked at",
    ] {
        if combined.contains(marker) {
            return Err(io::Error::other(format!(
                "{}: shell reported {marker:?}\nstatus: {:?}\nstdout: {stdout}\nstderr: {stderr}",
                case.id, output.status
            )));
        }
    }
    if output.status.signal().is_some() {
        return Err(io::Error::other(format!(
            "{}: terminated by a signal ({:?})",
            case.id, output.status
        )));
    }
    if case.expects_stub {
        let recorded = fs::read_to_string(log).unwrap_or_default();
        if recorded.trim().is_empty() {
            return Err(io::Error::other(format!(
                "{}: expected a stub invocation but none was recorded",
                case.id
            )));
        }
    }
    Ok(())
}

#[test]
fn complex_commands_complete_against_stubs() -> io::Result<()> {
    let executable = shell_executable()?;
    let fixture = ShellFixture::new()?;
    let log = fixture.root().join("stub-log");
    let stub_directory = stubs(&fixture.workspace(), &log)?;
    fixture.create_file("notexec", b"hello\n")?;
    let cases = parse_cases();
    assert!(!cases.is_empty(), "no harness cases parsed");

    let mut failures = Vec::new();
    for case in &cases {
        if let Err(error) = run_case(&executable, &fixture, &stub_directory, &log, case) {
            failures.push(error.to_string());
        }
    }
    fixture.close()?;
    assert!(
        failures.is_empty(),
        "{} command(s) failed:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    Ok(())
}
