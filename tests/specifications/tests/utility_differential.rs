// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The shell's stand-ins for standard utilities answer exactly what the host's
//! utility answers: for the same fixture tree and the same arguments, with
//! standard output a pipe under `LC_ALL=C`, `ls`, `du` and the `git` plumbing
//! the builtin hands over print the same bytes and exit with the same status.
//! Each `ls` row runs three ways (`--native`, auto mode, and the shell invoked
//! under the name `ls`, which is how the interactive shell's shims answer
//! scripts), each `du` and `git` row two. Options the in-process command does
//! not admit prove the handover: the real utility runs with the whole command
//! line. Over a hostile tree the in-process commands never panic and fail
//! exactly when the host fails.
//!
//! Reference programs come from the runner (`FSHELL_REFERENCE_LS`, `_DU`,
//! `_GIT`), which refuses a shim of the shell.
//!
//! Deliberately not compared, because BSD and GNU disagree or the output is
//! the shell's own: the `-l` layout (documented in `docs/BUILTINS.md`, and
//! different between the hosts), `-i` (the hosts pad the inode column), `-R`
//! with a single operand (BSD omits the first heading, GNU and POSIX print
//! it), a missing operand's exact status (BSD 1, GNU 2: only that both fail),
//! `du` over operands or links that reach one directory twice (GNU counts it
//! once, BSD twice), and the sizes `du` reports for other units (`-h`, `-b`),
//! which only one family spells. `ps` and `df` print records and the shell's
//! own tables when run in-process, and the hosts' tables differ from each
//! other; in auto mode they are the host's by construction.

use fshell_builtins::cmd::du::DU;
use fshell_builtins::cmd::fs::LS;
use fshell_engine::command::{CommandSpec, FlagValue, ValueKind};
use fshell_specifications::{artifact, shell_executable};
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use std::ffi::{CString, OsStr};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
enum Mode {
    Native,
    Auto,
    Utility,
}

#[derive(Debug, PartialEq, Eq)]
struct Observed {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr_empty: bool,
}

impl Observed {
    fn of(output: &ProcessOutput) -> Self {
        Self {
            code: output.status.code(),
            stdout: output.capture.stdout.clone(),
            stderr_empty: output.capture.stderr.is_empty(),
        }
    }
}

fn describe(observed: &Observed) -> String {
    format!(
        "status {:?}, stderr {}, stdout {:?}",
        observed.code,
        if observed.stderr_empty {
            "empty"
        } else {
            "non-empty"
        },
        String::from_utf8_lossy(&observed.stdout)
    )
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)
}

/// Give `path`, or the link itself, this modification time.
fn set_mtime(path: &Path, seconds: i64, nanoseconds: i64) -> io::Result<()> {
    let time = libc::timespec {
        tv_sec: seconds,
        tv_nsec: nanoseconds,
    };
    let path = c_path(path)?;
    // SAFETY: `path` is a valid C string and `times` points at two timespecs.
    let status = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            path.as_ptr(),
            [time, time].as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

const BASE_TIME: i64 = 1_700_000_000;

/// `d`: files, a hidden file, a larger file, directories, and links to a file
/// and to a directory, each with a distinct size and modification time, in an
/// order that is neither alphabetical nor by size (hosts break a tie in `-S`
/// differently). `t`: three files modified within one
/// second, which only the nanoseconds order.
fn listing_fixture() -> io::Result<ShellFixture> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("d/a.txt", b"abc")?;
    fixture.create_file("d/.hidden", b"")?;
    fixture.create_file("d/big.bin", &[b'x'; 5000])?;
    fixture.create_file("d/sub/inner", b"")?;
    fixture.create_directory("d/emptydir")?;
    let work = fixture.workspace();
    std::os::unix::fs::symlink("a.txt", work.join("d/link"))?;
    std::os::unix::fs::symlink("./sub/", work.join("d/dirlink"))?;
    for (name, offset) in [
        ("d/.hidden", 5),
        ("d/big.bin", 10),
        ("d/sub/inner", 15),
        ("d/sub", 20),
        ("d/dirlink", 30),
        ("d/link", 40),
        ("d/a.txt", 50),
        ("d/emptydir", 60),
        ("d", 80),
    ] {
        set_mtime(&work.join(name), BASE_TIME + offset, 0)?;
    }
    for (name, nanoseconds) in [("x", 300), ("y", 200), ("z", 100)] {
        let path = fixture.create_file(Path::new("t").join(name), b"")?;
        set_mtime(&path, BASE_TIME, nanoseconds)?;
    }
    set_mtime(&work.join("t"), BASE_TIME + 90, 0)?;
    Ok(fixture)
}

/// The directory entries a user may hit: a link to nothing, a directory that
/// cannot be read, a fifo, names a terminal cannot show, and a link to its own
/// parent. A filesystem that refuses non-UTF-8 names (APFS) lacks that entry.
struct Hostile {
    fixture: ShellFixture,
    unreadable: PathBuf,
}

impl Drop for Hostile {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.unreadable, std::fs::Permissions::from_mode(0o755));
    }
}

fn hostile_fixture() -> io::Result<Hostile> {
    use std::os::unix::fs::PermissionsExt;
    let fixture = ShellFixture::new()?;
    let work = fixture.workspace();
    fixture.create_file("h/ok.txt", b"ok")?;
    fixture.create_file("h/sub/nested.txt", b"nested")?;
    fixture.create_file("h/unreadable/secret", b"secret")?;
    fixture.create_file("h/new\nline", b"")?;
    match fixture.create_file(
        Path::new("h").join(OsStr::from_bytes(b"bad-\xff-name")),
        b"",
    ) {
        Ok(_) => {}
        Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => {}
        Err(error) => return Err(error),
    }
    std::os::unix::fs::symlink("nowhere", work.join("h/broken"))?;
    std::os::unix::fs::symlink(".", work.join("h/loop"))?;
    let fifo = c_path(&work.join("h/fifo"))?;
    // SAFETY: `fifo` is a valid C string.
    if unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let unreadable = work.join("h/unreadable");
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000))?;
    Ok(Hostile {
        fixture,
        unreadable,
    })
}

fn host(fixture: &ShellFixture, program: &str, arguments: &[&str]) -> io::Result<Observed> {
    let output = fixture
        .command(artifact(program)?)
        .args(arguments)
        .run()
        .map_err(io::Error::other)?;
    Ok(Observed::of(&output))
}

/// The shell's `PATH`: the directories of the reference programs, so the
/// utility the shell hands a command line to is the one it is compared with.
fn reference_path() -> io::Result<std::ffi::OsString> {
    let mut directories: Vec<PathBuf> = Vec::new();
    for variable in [
        "FSHELL_REFERENCE_LS",
        "FSHELL_REFERENCE_DU",
        "FSHELL_REFERENCE_GIT",
    ] {
        let program = artifact(variable)?;
        let directory = program
            .parent()
            .ok_or_else(|| io::Error::other(format!("{variable} has no directory")))?
            .to_path_buf();
        if !directories.contains(&directory) {
            directories.push(directory);
        }
    }
    directories.extend(["/usr/bin", "/bin"].map(PathBuf::from));
    std::env::join_paths(directories).map_err(io::Error::other)
}

fn shell(
    fixture: &ShellFixture,
    mode: Mode,
    name: &str,
    arguments: &[&str],
) -> io::Result<Observed> {
    let script = format!(
        "{name} {}",
        arguments
            .iter()
            .map(|argument| quoted(argument))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let output = match mode {
        Mode::Native => fixture
            .command(shell_executable()?)
            .env("PATH", reference_path()?)
            .args(["--no-color", "--no-dym", "--native", "-c", &script])
            .run(),
        Mode::Auto => fixture
            .command(shell_executable()?)
            .env("PATH", reference_path()?)
            .args(["--no-color", "--no-dym", "-c", &script])
            .run(),
        Mode::Utility => {
            let shim = fixture.root().join("shims").join(name);
            fixture
                .command(shim)
                .env("PATH", reference_path()?)
                .args(arguments)
                .run()
        }
    }
    .map_err(io::Error::other)?;
    Ok(Observed::of(&output))
}

/// `argument` as one word for either frontend: bare when it holds only
/// characters no frontend gives a meaning, single-quoted otherwise.
fn quoted(argument: &str) -> String {
    if argument
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./=,".contains(c))
    {
        argument.to_owned()
    } else {
        format!("'{argument}'")
    }
}

/// A directory named `shims` beside the workspace, holding `ls` as a symlink
/// to the shell: the shell run under another name is a different program.
fn install_shims(fixture: &ShellFixture) -> io::Result<()> {
    let shims = fixture.root().join("shims");
    std::fs::create_dir(&shims)?;
    std::os::unix::fs::symlink(shell_executable()?, shims.join("ls"))
}

/// One comparison: the arguments, and whether only success versus failure is
/// compared (hosts number their failures differently).
struct Row {
    arguments: &'static [&'static str],
    failure_only: bool,
}

const fn row(arguments: &'static [&'static str]) -> Row {
    Row {
        arguments,
        failure_only: false,
    }
}

const fn failing(arguments: &'static [&'static str]) -> Row {
    Row {
        arguments,
        failure_only: true,
    }
}

const LS_ROWS: &[Row] = &[
    row(&["d"]),
    row(&["-1", "d"]),
    row(&["-a", "d"]),
    row(&["-d", "d"]),
    row(&["-d", "d/sub", "d/a.txt"]),
    row(&["-r", "d"]),
    row(&["-ar", "d"]),
    row(&["-S", "d"]),
    row(&["-rS", "d"]),
    row(&["-t", "d"]),
    row(&["-rt", "d"]),
    row(&["-t", "t"]),
    row(&["-L", "d"]),
    row(&["d/dirlink"]),
    row(&["-d", "d/dirlink"]),
    row(&["d/link"]),
    row(&["d/a.txt", "d/sub"]),
    row(&["d/sub", "d/emptydir"]),
    row(&["d/sub", "d/a.txt", "d/link", "d/emptydir"]),
    row(&["-a", "d/sub", "d/emptydir"]),
    row(&["-t", "d/sub", "d/a.txt", "d/emptydir", "d/link"]),
    row(&["-R", "d", "d/sub"]),
    row(&["-R", "d/emptydir", "d/sub"]),
    row(&["-R", "d/a.txt", "d/emptydir"]),
    row(&["-aR", "d/sub", "d/emptydir"]),
    row(&["-Rd", "d"]),
    row(&["d", "d"]),
    failing(&["d/missing"]),
    failing(&["d/missing", "d/sub"]),
    failing(&["d/a.txt", "d/missing", "d/sub"]),
    row(&["-A", "d"]),
    row(&["-F", "d"]),
    row(&["-F", "d/dirlink", "d/a.txt"]),
    row(&["-p", "d"]),
    row(&["-m", "d"]),
    row(&["-C", "d"]),
    row(&["-x", "d"]),
    row(&["-k", "d"]),
    row(&["-s", "d"]),
    row(&["-n", "d"]),
    row(&["-o", "d"]),
    row(&["-g", "d"]),
    row(&["-c", "d"]),
    row(&["-u", "d"]),
    row(&["-U", "d"]),
    row(&["-f", "d"]),
];

/// Names a terminal must not be shown as they are. With standard output a
/// pipe the hosts write each name's bytes, one per line, and scripts read them
/// back.
const AWKWARD_ROWS: &[Row] = &[
    row(&["d"]),
    row(&["-1", "d"]),
    row(&["-a", "d"]),
    row(&["-d", "d/back\\slash"]),
    row(&["-d", "d/new\nline"]),
    row(&["-d", "d/tab\there"]),
    row(&["d/back\\slash"]),
    row(&["d/tab\there"]),
    row(&["d/new\nline", "d/back\\slash", "d/plain"]),
    row(&["we\\ird", "d"]),
    row(&["-d", "we\\ird", "d/tab\there"]),
    row(&["-1", "we\\ird"]),
];

/// `d` holds names with a backslash, a tab, a newline and, where the
/// filesystem allows, a byte that is not UTF-8; `we\ird` is a directory whose
/// name needs the same care when it heads a listing.
fn awkward_fixture() -> io::Result<ShellFixture> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("d/plain", b"")?;
    fixture.create_file("d/back\\slash", b"")?;
    fixture.create_file("d/tab\there", b"")?;
    fixture.create_file("d/new\nline", b"")?;
    fixture.create_file("we\\ird/inside", b"")?;
    match fixture.create_file(
        Path::new("d").join(OsStr::from_bytes(b"bad-\xff-name")),
        b"",
    ) {
        Ok(_) => {}
        Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => {}
        Err(error) => return Err(error),
    }
    Ok(fixture)
}

const DU_ROWS: &[Row] = &[
    row(&["-k", "d"]),
    row(&["-sk", "d"]),
    row(&["-ak", "d"]),
    row(&["-k", "d/sub", "d/emptydir"]),
    row(&["-xk", "d"]),
    row(&["-ck", "d"]),
    row(&["-k", "d/a.txt"]),
    row(&["-k", "d/missing", "d/sub"]),
];

fn compare(
    fixture: &ShellFixture,
    rows: &[Row],
    program: &str,
    name: &str,
    mode: Mode,
) -> io::Result<()> {
    let mut mismatches = Vec::new();
    for row in rows {
        let expected = host(fixture, program, row.arguments)?;
        let observed = shell(fixture, mode, name, row.arguments)?;
        let same = if row.failure_only {
            expected.code != Some(0)
                && observed.code != Some(0)
                && expected.stdout == observed.stdout
                && expected.stderr_empty == observed.stderr_empty
        } else {
            expected == observed
        };
        if !same {
            mismatches.push(format!(
                "{name} {} ({mode:?})\n  host: {}\n  fsh:  {}",
                row.arguments.join(" "),
                describe(&expected),
                describe(&observed)
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} differ from the host:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
    Ok(())
}

#[test]
fn ls_in_process_prints_what_the_host_prints() -> io::Result<()> {
    let fixture = listing_fixture()?;
    compare(&fixture, LS_ROWS, "FSHELL_REFERENCE_LS", "ls", Mode::Native)?;
    fixture.close()
}

#[test]
fn ls_in_auto_mode_prints_what_the_host_prints() -> io::Result<()> {
    let fixture = listing_fixture()?;
    compare(&fixture, LS_ROWS, "FSHELL_REFERENCE_LS", "ls", Mode::Auto)?;
    fixture.close()
}

#[test]
fn ls_run_under_its_name_prints_what_the_host_prints() -> io::Result<()> {
    let fixture = listing_fixture()?;
    install_shims(&fixture)?;
    compare(
        &fixture,
        LS_ROWS,
        "FSHELL_REFERENCE_LS",
        "ls",
        Mode::Utility,
    )?;
    fixture.close()
}

#[test]
fn ls_in_process_writes_awkward_names_as_the_host_does() -> io::Result<()> {
    let fixture = awkward_fixture()?;
    compare(
        &fixture,
        AWKWARD_ROWS,
        "FSHELL_REFERENCE_LS",
        "ls",
        Mode::Native,
    )?;
    fixture.close()
}

#[test]
fn ls_in_auto_mode_writes_awkward_names_as_the_host_does() -> io::Result<()> {
    let fixture = awkward_fixture()?;
    compare(
        &fixture,
        AWKWARD_ROWS,
        "FSHELL_REFERENCE_LS",
        "ls",
        Mode::Auto,
    )?;
    fixture.close()
}

#[test]
fn ls_run_under_its_name_writes_awkward_names_as_the_host_does() -> io::Result<()> {
    let fixture = awkward_fixture()?;
    install_shims(&fixture)?;
    compare(
        &fixture,
        AWKWARD_ROWS,
        "FSHELL_REFERENCE_LS",
        "ls",
        Mode::Utility,
    )?;
    fixture.close()
}

#[test]
fn du_in_process_prints_what_the_host_prints() -> io::Result<()> {
    let fixture = listing_fixture()?;
    compare(&fixture, DU_ROWS, "FSHELL_REFERENCE_DU", "du", Mode::Native)?;
    fixture.close()
}

#[test]
fn du_in_auto_mode_prints_what_the_host_prints() -> io::Result<()> {
    let fixture = listing_fixture()?;
    compare(&fixture, DU_ROWS, "FSHELL_REFERENCE_DU", "du", Mode::Auto)?;
    fixture.close()
}

#[test]
fn a_long_listing_of_a_named_directory_has_neither_a_total_nor_a_path_it_was_not_given()
-> io::Result<()> {
    let fixture = listing_fixture()?;
    for (arguments, last_field) in [
        (&["-ld", "d/sub"][..], "d/sub"),
        (&["-ld", "d/a.txt"][..], "d/a.txt"),
    ] {
        let observed = shell(&fixture, Mode::Native, "ls", arguments)?;
        let text = String::from_utf8_lossy(&observed.stdout).into_owned();
        assert_eq!(observed.code, Some(0), "{text}");
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(
            text.trim_end().ends_with(&format!(" {last_field}")),
            "{text}"
        );
        assert!(observed.stderr_empty);
    }
    let listing = shell(&fixture, Mode::Native, "ls", &["-l", "d/sub"])?;
    let text = String::from_utf8_lossy(&listing.stdout).into_owned();
    assert!(text.starts_with("total "), "{text}");
    assert!(text.trim_end().ends_with(" inner"), "{text}");
    fixture.close()
}

#[test]
fn utility_mode_without_a_real_ls_keeps_its_own_error() -> io::Result<()> {
    let fixture = listing_fixture()?;
    install_shims(&fixture)?;
    let output = fixture
        .command(fixture.root().join("shims/ls"))
        .env("PATH", fixture.root().join("shims"))
        .args(["-F", "d"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.capture.stdout.is_empty(), "{output:?}");
    assert!(!output.capture.stderr.is_empty(), "{output:?}");
    fixture.close()
}

#[test]
fn utility_mode_hands_arguments_that_are_not_text_to_the_real_ls() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    install_shims(&fixture)?;
    let bad = std::ffi::OsString::from_vec(b"no-\xff-such".to_vec());
    let host = fixture
        .command(artifact("FSHELL_REFERENCE_LS")?)
        .arg(&bad)
        .run()
        .map_err(io::Error::other)?;
    let shim = fixture
        .command(fixture.root().join("shims/ls"))
        .arg(&bad)
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(Observed::of(&shim), Observed::of(&host));
    assert_ne!(shim.status.code(), Some(0));
    fixture.close()
}

/// The `git` invocations the builtin hands to the real `git`, run inside a
/// repository the host's git made.
#[test]
fn git_plumbing_the_builtin_hands_over_prints_what_git_prints() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let git = artifact("FSHELL_REFERENCE_GIT")?;
    let run_git = |arguments: &[&str]| -> io::Result<ProcessOutput> {
        fixture
            .command(&git)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "A U Thor")
            .env("GIT_AUTHOR_EMAIL", "author@example.com")
            .env("GIT_COMMITTER_NAME", "A U Thor")
            .env("GIT_COMMITTER_EMAIL", "author@example.com")
            .args(arguments)
            .run()
            .map_err(io::Error::other)
    };
    fixture.create_file("r/tracked.txt", b"one\n")?;
    fixture.create_file("r/other.txt", b"two\n")?;
    for arguments in [
        &["-C", "r", "init", "--quiet"][..],
        &["-C", "r", "add", "tracked.txt", "other.txt"],
        &["-C", "r", "commit", "--quiet", "-m", "first"],
    ] {
        let output = run_git(arguments)?;
        assert_eq!(output.status.code(), Some(0), "{output:?}");
    }
    std::fs::write(fixture.workspace().join("r/tracked.txt"), b"changed\n")?;
    fixture.create_file("r/untracked.txt", b"new\n")?;

    let path = reference_path()?;
    let mut mismatches = Vec::new();
    for arguments in [
        &["rev-parse", "HEAD"][..],
        &["rev-parse", "--show-toplevel"],
        &["ls-files"],
        &["status", "--porcelain"],
        &["status", "--short", "--branch"],
        &["status"],
        &["log", "--oneline"],
        &["branch"],
        &["diff", "--stat"],
    ] {
        let mut expected_arguments = vec!["-C", "r"];
        expected_arguments.extend_from_slice(arguments);
        let expected = Observed::of(&run_git(&expected_arguments)?);
        let script = format!("cd r; git {}", arguments.join(" "));
        for mode in [["--native"].as_slice(), [].as_slice()] {
            let output = fixture
                .command(shell_executable()?)
                .env("PATH", &path)
                .args(["--no-color", "--no-dym"])
                .args(mode)
                .args(["-c", &script])
                .run()
                .map_err(io::Error::other)?;
            let observed = Observed::of(&output);
            if observed != expected {
                mismatches.push(format!(
                    "git {} ({mode:?})\n  git: {}\n  fsh: {}",
                    arguments.join(" "),
                    describe(&expected),
                    describe(&observed)
                ));
            }
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    fixture.close()
}

/// How a flag of `spec` is written on a command line, with a value where it
/// takes one.
fn flag_words(spec: &CommandSpec) -> Vec<(String, Option<char>)> {
    spec.signature
        .flags
        .iter()
        .map(|flag| {
            let word = match (&flag.value, flag.short, flag.long) {
                (FlagValue::Required(value) | FlagValue::Optional { value, .. }, short, long) => {
                    let sample = match &value.kind {
                        ValueKind::Choice(choices) => {
                            choices.first().map_or("x", |choice| choice.value)
                        }
                        ValueKind::Count | ValueKind::Int | ValueKind::Number => "1",
                        _ => "x*",
                    };
                    match (long, short) {
                        (Some(long), _) => format!("--{long}={sample}"),
                        (None, Some(short)) => format!("-{short}{sample}"),
                        (None, None) => String::new(),
                    }
                }
                (_, Some(short), _) => format!("-{short}"),
                (_, None, Some(long)) => format!("--{long}"),
                (_, None, None) => String::new(),
            };
            (word, flag.short)
        })
        .filter(|(word, _)| !word.is_empty())
        .collect()
}

fn assert_no_crash(label: &str, observed: &ProcessOutput, failures: &mut Vec<String>) {
    let stderr = String::from_utf8_lossy(&observed.capture.stderr);
    if observed.status.code() == Some(101)
        || observed.status.code().is_none()
        || stderr.contains("panicked")
        || stderr.contains("internal panic")
    {
        failures.push(format!("{label}: {:?}\n{stderr}", observed.status));
    }
}

/// Run `name` in-process with each admitted option over the hostile tree,
/// recursively and not, and as a pipeline source: it never crashes, and for
/// the options the host spells the same way it fails exactly when the host does.
fn survive(
    spec: &CommandSpec,
    name: &str,
    program: &str,
    shared: &[char],
    operand_sets: &[&[&str]],
) -> io::Result<()> {
    let hostile = hostile_fixture()?;
    let fixture = &hostile.fixture;
    let mut failures = Vec::new();
    for (word, short) in flag_words(spec) {
        for operands in operand_sets {
            let mut arguments = vec![word.as_str()];
            arguments.extend_from_slice(operands);
            let script = format!("{name} {}", arguments.join(" "));
            let output = fixture
                .command(shell_executable()?)
                .args(["--no-color", "--no-dym", "--native", "-c", &script])
                .run()
                .map_err(io::Error::other)?;
            assert_no_crash(&script, &output, &mut failures);
            if short.is_some_and(|short| shared.contains(&short)) {
                let expected = host(fixture, program, &arguments)?;
                let observed = Observed::of(&output);
                let both_fail = expected.code != Some(0) && observed.code != Some(0);
                if expected.code != observed.code && !both_fail {
                    failures.push(format!(
                        "{script}: host {}, fsh {}",
                        describe(&expected),
                        describe(&observed)
                    ));
                }
            }
        }
        let piped = format!("{name} {} h | count", word);
        let output = fixture
            .command(shell_executable()?)
            .args(["--no-color", "--no-dym", "--native", "-c", &piped])
            .run()
            .map_err(io::Error::other)?;
        assert_no_crash(&piped, &output, &mut failures);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    drop(hostile);
    Ok(())
}

#[test]
fn every_option_ls_admits_survives_a_hostile_tree() -> io::Result<()> {
    survive(
        &LS,
        "ls",
        "FSHELL_REFERENCE_LS",
        &['a', 'd', 'l', '1', 'S', 't', 'r', 'L', 'R'],
        &[&["h"], &["-R", "h"]],
    )
}

#[test]
fn every_option_du_admits_survives_a_hostile_tree() -> io::Result<()> {
    survive(
        &DU,
        "du",
        "FSHELL_REFERENCE_DU",
        &['a', 'k', 'L', 'x', 's', 'c'],
        &[&["h"], &["-k", "h"]],
    )
}
