// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The examples in `README.md`, executed.
//!
//! Every block in the README that runs a command is pinned here, so the prose
//! cannot describe a pipeline the shell does not run or an output it does not
//! print. Where the README quotes output that depends on this repository's own
//! files or history, the fixture rebuilds the same shape and the test pins the
//! documented rendering; where the output depends on the machine (`ps`, `df`),
//! the test pins the filter and the record shape.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use serde_json::Value;
use std::io;
use std::path::Path;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn native(fixture: &ShellFixture, script: &str) -> io::Result<ProcessOutput> {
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

fn records(output: &ProcessOutput) -> Vec<Value> {
    stdout(output)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).expect("a query builtin emits one JSON record per line")
        })
        .collect()
}

fn assert_success(output: &ProcessOutput) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={:?} stderr={:?}",
        stdout(output),
        stderr(output)
    );
    assert_eq!(stderr(output), "", "the example writes no diagnostic");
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
        .env("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z")
        .env("GIT_COMMITTER_NAME", "Specification")
        .env("GIT_COMMITTER_EMAIL", "spec@example.com")
        .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
        .env("LANG", "C")
        .args(args)
        .output()
}

/// A repository with three commits and one file modified in the worktree.
fn repository(fixture: &ShellFixture) -> io::Result<()> {
    fixture.create_file("tracked.txt", b"first\n")?;
    let workspace = fixture.workspace();
    let output = run_git(
        &workspace,
        &["-c", "init.defaultBranch=main", "init", "--quiet"],
    )?;
    assert!(output.status.success(), "{output:?}");
    for (index, subject) in ["first commit", "second commit", "third commit"]
        .into_iter()
        .enumerate()
    {
        std::fs::write(workspace.join("tracked.txt"), format!("revision {index}\n"))?;
        for args in [
            vec!["add", "tracked.txt"],
            vec!["commit", "--quiet", "-m", subject],
        ] {
            let output = run_git(&workspace, &args)?;
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    // `git status` cannot see a change that is already committed.
    std::fs::write(workspace.join("tracked.txt"), b"modified in the worktree\n")?;
    Ok(())
}

#[test]
fn listing_docs_over_twenty_kilobytes() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // The sizes the README's table quotes, so the block is reproduced exactly.
    for (name, size) in [
        ("LANGUAGE.md", 37898),
        ("PERFORMANCE-AUDIT.md", 31129),
        ("ARCHITECTURE.md", 25986),
        ("BUILTINS.md", 21540),
        ("PIPELINES.md", 16477),
    ] {
        fixture.create_file(format!("docs/{name}"), &vec![b'x'; size])?;
    }
    let output = native(
        &fixture,
        "ls docs | filter size > 20KB | sort size desc | map name size | @table",
    )?;
    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "\
| name                 | size  |
|----------------------|-------|
| LANGUAGE.md          | 37898 |
| PERFORMANCE-AUDIT.md | 31129 |
| ARCHITECTURE.md      | 25986 |
| BUILTINS.md          | 21540 |

"
    );
    fixture.close()
}

#[test]
fn git_log_table() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    let output = native(&fixture, "git log 3 | map short author subject | @table")?;
    assert_success(&output);
    let table = stdout(&output);
    let lines: Vec<&str> = table.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines[0], "| short   | author        | subject       |");
    assert_eq!(lines[1], "|---------|---------------|---------------|");
    assert_eq!(lines.len(), 5, "{table}");
    let cells = |line: &str| -> Vec<String> {
        line.split('|')
            .skip(1)
            .map(str::trim)
            .filter(|cell| !cell.is_empty())
            .map(str::to_string)
            .collect()
    };
    let first = cells(lines[4]);
    assert_eq!(first[1], "Specification", "{table}");
    assert_eq!(first[2], "first commit", "{table}");
    let subjects: Vec<String> = lines[2..]
        .iter()
        .map(|line| cells(line)[2].clone())
        .collect();
    assert_eq!(subjects, ["third commit", "second commit", "first commit"]);
    for line in &lines[2..] {
        let short = cells(line)[0].clone();
        assert_eq!(short.len(), 7, "a short hash is seven hex digits: {table}");
        assert!(
            short.chars().all(|c| c.is_ascii_hexdigit()),
            "a short hash is hexadecimal: {table}"
        );
    }
    fixture.close()
}

#[test]
fn failed_requests_from_a_json_log() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "requests.ndjson",
        br#"{"path":"/a","status":500,"ms":12}
{"path":"/b","status":200,"ms":3}
{"path":"/c","status":503,"ms":7}
"#,
    )?;
    let output = native(
        &fixture,
        "cat requests.ndjson | @json | filter status >= 500 | map path ms",
    )?;
    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "{\"path\":\"/a\",\"ms\":12}\n{\"path\":\"/c\",\"ms\":7}\n"
    );
    fixture.close()
}

#[test]
fn modified_files_from_git_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    repository(&fixture)?;
    fixture.create_file("scratch.txt", b"untracked\n")?;
    let output = native(
        &fixture,
        "git status | filter worktree == \"modified\" | map path",
    )?;
    assert_success(&output);
    assert_eq!(stdout(&output), "{\"path\":\"tracked.txt\"}\n");
    fixture.close()
}

#[test]
fn largest_directories() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("big/a.bin", &[b'a'; 4000])?;
    fixture.create_file("small/b.bin", &[b'b'; 1000])?;
    fixture.create_file("nested/deep/c.bin", b"c")?;
    let output = native(&fixture, "du -d 1 | sort size desc | limit 5")?;
    assert_success(&output);
    let records = records(&output);
    assert!(!records.is_empty(), "du reports at least the root");
    let mut sizes = records
        .iter()
        .map(|record| record["size"].as_u64().expect("du sizes are integers"));
    let mut previous = sizes.next().expect("at least one record");
    for size in sizes {
        assert!(size <= previous, "sizes descend: {records:?}");
        previous = size;
    }
    let paths: Vec<&str> = records
        .iter()
        .map(|record| record["path"].as_str().expect("every du record has a path"))
        .collect();
    assert!(paths.contains(&"./big"), "{paths:?}");
    assert!(
        paths.len() <= 5,
        "the example keeps five records: {paths:?}"
    );
    fixture.close()
}

#[test]
fn filesystems_over_ninety_percent() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "df | filter use_percent > 90")?;
    assert_success(&output);
    let records = records(&output);
    // The machine decides how many filesystems are that full; the filter has to
    // compare the number, not its rendered text (`9.5%` is not `> 90`).
    for record in &records {
        let percent = record["use_percent"]
            .as_i64()
            .expect("a df record has an integer use_percent");
        assert!(
            percent > 90,
            "the filter keeps only full filesystems: {record}"
        );
    }
    fixture.close()
}

#[test]
fn processes_over_twenty_percent_cpu() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "ps | filter cpu > 20.0 | sort cpu desc | @table")?;
    assert_success(&output);
    let table = stdout(&output);
    if table.trim() == "(no results)" {
        return fixture.close();
    }
    let header = table.lines().next().expect("a table has a header");
    for field in ["pid", "ppid", "user", "cpu", "rss", "state"] {
        assert!(header.contains(field), "the header names {field}: {header}");
    }
    fixture.close()
}

#[test]
fn active_users_as_csv() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "users.json",
        br#"[{"name":"Ada","email":"ada@example.com","active":true},{"name":"Bob","email":"bob@example.com","active":false}]"#,
    )?;
    let output = native(
        &fixture,
        "cat users.json | @json | filter active == true | map name email | @csv > active.csv",
    )?;
    assert_success(&output);
    assert_eq!(
        fixture.read_file("active.csv")?,
        b"name,email\nAda,ada@example.com\n"
    );
    fixture.close()
}

#[test]
fn processes_as_json_lines() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "ps | filter cpu > 20.0 | @json")?;
    assert_success(&output);
    for line in stdout(&output)
        .lines()
        .filter(|line| !line.trim().is_empty())
    {
        let record: Value = serde_json::from_str(line).expect("one JSON object per line");
        assert!(record["pid"].is_i64(), "{record}");
    }
    fixture.close()
}

#[test]
fn json_path_selection() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "payload.fsh",
        br#"let payload = '{"items": [{"id": 3}, {"id": 9}]}'
echo $payload | json '.items[].id'
"#,
    )?;
    let script = fixture.workspace().join("payload.fsh");
    let output = command(&fixture)?.arg(script.as_os_str()).run();
    let output = output.map_err(|error| io::Error::other(error.to_string()))?;
    assert_success(&output);
    assert_eq!(stdout(&output), "3\n9\n");
    fixture.close()
}

#[test]
fn boundary_formats() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        "let rows = [{name: \"a\", size: 1}, {name: \"longer\", size: 2000}]; $rows | @table",
    )?;
    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "\
| name   | size |
|--------|------|
| a      | 1    |
| longer | 2000 |

"
    );

    let output = native(
        &fixture,
        "let rows = [{name: \"a\", size: 1}]; $rows | @yaml",
    )?;
    assert_success(&output);
    assert_eq!(stdout(&output), "name: a\nsize: 1\n\n");

    let output = native(
        &fixture,
        "let rows = [{name: \"a\", size: 1}]; $rows | @msgpack",
    )?;
    assert_success(&output);
    assert_eq!(
        output.capture.stdout,
        [
            0x82, 0xa4, b'n', b'a', b'm', b'e', 0xa1, b'a', 0xa4, b's', b'i', b'z', b'e', 0x01
        ],
        "msgpack encodes the plain record, never the type/value envelope"
    );
    fixture.close()
}

#[test]
fn size_literals() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        "let rows = [{name: \"ten\", size: 10KB}, {name: \"binary\", size: 10KiB}]\n\
         $rows | map name size",
    )?;
    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "{\"name\":\"ten\",\"size\":10000}\n{\"name\":\"binary\",\"size\":10240}\n"
    );
    fixture.close()
}

#[test]
fn posix_script_file() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "setup.sh",
        b"echo \"setup in $(basename \"$PWD\")\"\nfor n in one two; do echo \"step $n\"; done\n",
    )?;
    let script = fixture.workspace().join("setup.sh");
    let output = command(&fixture)?
        .arg("--posix")
        .arg(script.as_os_str())
        .run()
        .map_err(io::Error::other)?;
    assert_success(&output);
    assert_eq!(stdout(&output), "setup in work\nstep one\nstep two\n");
    fixture.close()
}

#[test]
fn posix_block_inside_a_script() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("one.log", b"one\n")?;
    fixture.create_file("two.log", b"two\n")?;
    let output = native(&fixture, "sh { for f in *.log; do echo \"log: $f\"; done }")?;
    assert_success(&output);
    assert_eq!(stdout(&output), "log: one.log\nlog: two.log\n");
    fixture.close()
}

#[test]
fn source_a_bash_script() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "activate.bash",
        b"export VENV_PATH=/venv\nalias activate_it=\"echo activated\"\n",
    )?;
    let output = native(
        &fixture,
        "source --bash ./activate.bash\necho $VENV_PATH\nactivate_it",
    )?;
    assert_success(&output);
    assert_eq!(stdout(&output), "/venv\nactivated\n");
    fixture.close()
}

#[test]
fn deploy_function_and_match() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "deploy.fsh",
        br#"fn deploy(service: String, port: Int) {
    echo "deploying {service} on port {port}"
}

let stage = "prod"

match $stage {
    "prod" => { deploy "api" 443 }
    _      => { deploy "api" 8080 }
}
"#,
    )?;
    let script = fixture.workspace().join("deploy.fsh");
    let output = command(&fixture)?
        .arg(script.as_os_str())
        .run()
        .map_err(io::Error::other)?;
    assert_success(&output);
    assert_eq!(stdout(&output), "deploying api on port 443\n");
    fixture.close()
}

#[test]
fn errors_as_values() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        "try {\n    let port: Int = \"8080\"\n} catch |err| {\n    echo \"bad config: {err.message}\"\n}",
    )?;
    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "bad config: `port`: expected `Int`, found `String`\n"
    );
    fixture.close()
}

#[test]
fn on_exit_block() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "on exit { echo cleanup }\necho body")?;
    assert_success(&output);
    assert_eq!(stdout(&output), "body\ncleanup\n");
    fixture.close()
}

#[test]
fn every_loop() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        "let n = 0\nevery 1s { n += 1; echo tick $n; if n == 2 { break } }",
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), "tick 1\ntick 2\n");
    let announcements = stderr(&output);
    assert!(
        announcements.contains("— every 1s @ "),
        "each tick is announced on stderr: {announcements:?}"
    );
    assert!(
        !announcements.contains('\u{1b}'),
        "--no-color keeps escape sequences out of stderr: {announcements:?}"
    );
    fixture.close()
}

#[test]
fn parse_error_report() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("build.fsh", b"let x = [1, 2,, 3]\n")?;
    // The README quotes a terminal session; a captured stderr is a pipe and
    // `Auto` would choose the compact form.
    let output = command(&fixture)?
        .args(["--error-format", "human", "build.fsh"])
        .run();
    let output = output.map_err(|error| io::Error::other(error.to_string()))?;
    assert_eq!(output.status.code(), Some(1));
    let report = stderr(&output);
    assert_eq!(
        report.trim_end(),
        "\
error[FSH-PARSE-005]: expected an expression, found `,`
  ╭▸ build.fsh:1:15
  │
1 │ let x = [1, 2,, 3]
  │               ━
  │
  ╰ help: remove the extra `,`"
    );
    fixture.close()
}

#[test]
fn unterminated_string_report() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--error-format", "human", "-c", "let greeting = \"hello"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output).trim_end(),
        "\
error[FSH-PARSE-003]: unterminated string
  ╭▸ <command-line>:1:16
  │
1 │ let greeting = \"hello
  │                ━ this `\"` is never closed
  ╰╴
help: add `\"` to close it
  ╭╴
1 │ let greeting = \"hello\"
  ╰╴                     +"
    );
    fixture.close()
}

#[test]
fn misspelt_field_is_reported_before_running() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.txt", b"a\n")?;
    let output = command(&fixture)?
        .args([
            "--native",
            "--error-format",
            "human",
            "-c",
            "ls | sort sise",
        ])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output).trim_end(),
        "\
error[FSH-PIPE-004]: no record reaching this stage has a field `sise`
  ╭▸ <command-line>:1:11
  │
1 │ ls | sort sise
  │           ━━━━
  │
  ╰ note: the records carry `name`, `type`, `size`, `last_modified`, `permissions`, `git_status`, `is_executable`, `is_symlink`
help: did you mean `size`?
  ╭╴
1 - ls | sort sise
1 + ls | sort size
  ╰╴"
    );
    let output = native(&fixture, "ls | filter type == \"file\" | map name | @json")?;
    assert_success(&output);
    assert_eq!(stdout(&output), "{\"name\":\"a.txt\"}\n");
    fixture.close()
}

#[test]
fn error_codes_and_json_reports() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "explain FSH-PARSE-005")?;
    assert_success(&output);
    let explanation = stdout(&output);
    assert!(
        explanation.contains("FSH-PARSE-005"),
        "the explanation names the code: {explanation}"
    );
    assert!(
        explanation.contains("A required keyword, identifier, or token was missing."),
        "the explanation repeats the code's description: {explanation}"
    );
    assert!(
        explanation.contains(
            "docs: https://github.com/FraSharp/fshell/blob/HEAD/docs/ERRORS.md#fsh-parse-005"
        ),
        "the explanation links the index: {explanation}"
    );

    let output = native(&fixture, "explain --list")?;
    assert_success(&output);
    let codes: Vec<Value> = records(&output);
    assert!(
        codes.iter().any(|entry| entry["code"] == "FSH-PARSE-005"
            && entry["name"].is_string()
            && entry["description"].is_string()),
        "--list describes every code as a record"
    );

    fixture.create_file("broken.fsh", b"let x = [1, 2,, 3]\n")?;
    let script = fixture.workspace().join("broken.fsh");
    let output = command(&fixture)?
        .args(["--error-format", "json"])
        .arg(script.as_os_str())
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.capture.stderr).map_err(io::Error::other)?;
    assert_eq!(report["code"], "FSH-PARSE-005");
    assert_eq!(report["name"], "ExpectedToken");
    assert_eq!(report["message"], "expected an expression, found `,`");
    fixture.close()
}

#[test]
fn mark_and_grep() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "build.log",
        b"compiling fshell-core\ncompiling fshell-engine\nwarning: unused variable `x`\ncompiling fshell-repl\nfinished in 41s\n",
    )?;
    let output = native(&fixture, "cat build.log | mark warning")?;
    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "compiling fshell-core\ncompiling fshell-engine\n> warning: unused variable `x`\ncompiling fshell-repl\nfinished in 41s\n"
    );
    let output = native(&fixture, "cat build.log | grep warning")?;
    assert_success(&output);
    assert_eq!(stdout(&output), "warning: unused variable `x`\n");
    fixture.close()
}

#[test]
fn bar_chart() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(
        &fixture,
        "let rows = [{path: \"alpha\", size: 1500000}, {path: \"beta\", size: 1200000}, {path: \"gamma\", size: 942100}]\n\
         $rows | map path size | @bar",
    )?;
    assert_success(&output);
    let chart = stdout(&output);
    let lines: Vec<&str> = chart.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines.len(), 3, "{chart}");
    for (line, (path, label)) in lines.iter().zip([
        ("alpha  ", "1.5 MB"),
        ("beta   ", "1.2 MB"),
        ("gamma  ", "942.1 KB"),
    ]) {
        assert!(line.starts_with(path), "{line:?} starts with the path");
        assert!(
            line.trim_end().ends_with(label),
            "{line:?} ends with {label}"
        );
        assert!(line.contains('█'), "{line:?} draws a bar");
    }
    assert!(
        lines[0].matches('█').count() >= lines[1].matches('█').count(),
        "bars scale with size: {chart}"
    );
    fixture.close()
}

#[test]
fn pipeline_reference_rows() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("large.bin", &[b'x'; 1_500_000])?;
    fixture.create_file("empty.txt", b"")?;
    fixture.create_file("also-empty.txt", b"")?;

    let output = native(&fixture, "ls | filter size > 1MB | map name")?;
    assert_success(&output);
    assert_eq!(stdout(&output), "{\"name\":\"large.bin\"}\n");

    let output = native(&fixture, "ps | map pid (cpu / 100.0)")?;
    assert_success(&output);
    let first = records(&output)
        .into_iter()
        .next()
        .expect("ps lists the running processes");
    assert!(first["pid"].is_i64(), "{first}");
    assert!(
        first["col_1"].is_f64(),
        "the computed column is a float: {first}"
    );

    let output = native(&fixture, "ls | sort size desc | map name")?;
    assert_success(&output);
    assert!(
        stdout(&output).starts_with("{\"name\":\"large.bin\"}\n"),
        "the biggest file sorts first: {}",
        stdout(&output)
    );

    let output = native(&fixture, "ps | sort cpu desc | limit 5")?;
    assert_success(&output);
    let cpus: Vec<f64> = records(&output)
        .iter()
        .map(|record| {
            record["cpu"]
                .as_f64()
                .expect("a ps record has a numeric cpu")
        })
        .collect();
    assert!(cpus.len() <= 5, "{cpus:?}");
    assert!(
        cpus.windows(2).all(|pair| pair[0] >= pair[1]),
        "cpu descends: {cpus:?}"
    );

    let output = native(&fixture, "ls | filter size == 0 | count")?;
    assert_success(&output);
    assert_eq!(stdout(&output), "2\n");

    fixture.create_file("warn.log", b"a\nthe WARN line\nb\n")?;
    let output = native(&fixture, "cat warn.log | mark \"WARN\"")?;
    assert_success(&output);
    assert_eq!(stdout(&output), "a\n> the WARN line\nb\n");

    fixture.create_file("archive.tar", b"abc")?;
    let output = native(&fixture, "cat archive.tar | hash")?;
    assert_success(&output);
    let record = records(&output)
        .into_iter()
        .next()
        .expect("hash reports the stream digest");
    assert_eq!(record["_count"], 1, "{record}");
    let digest = record["_hash"].as_str().expect("the digest is a string");
    assert_eq!(digest.len(), 64, "the default algorithm is 256 bits");
    assert!(digest.chars().all(|c| c.is_ascii_hexdigit()), "{digest}");
    fixture.close()
}

#[test]
fn history_queries() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // The invocation recording its own row is written on a worker thread, so a
    // fresh ledger only has an entry once an earlier command has finished.
    let failed = native(&fixture, "false")?;
    assert_eq!(failed.status.code(), Some(1), "false fails");
    let output = native(&fixture, "history --stats")?;
    assert_success(&output);
    let stats = records(&output)
        .into_iter()
        .next()
        .expect("--stats is one record");
    assert!(
        stats["total_commands"]
            .as_i64()
            .is_some_and(|total| total >= 1),
        "this invocation is in the ledger: {stats}"
    );
    assert!(stats["success_rate_percent"].is_f64(), "{stats}");
    assert!(stats["top_commands"].is_array(), "{stats}");

    let output = native(&fixture, "history --cwd")?;
    assert_success(&output);
    let entries = records(&output);
    assert!(!entries.is_empty(), "the ledger records this directory");
    let workspace = fixture.workspace().canonicalize()?;
    let workspace = workspace.to_str().expect("a UTF-8 fixture path");
    for entry in &entries {
        assert_eq!(entry["cwd"], workspace, "{entry}");
    }

    let output = native(&fixture, "history --exit 1 --limit 10")?;
    assert_success(&output);
    let failures = records(&output);
    assert!(
        failures
            .iter()
            .all(|entry| entry["exit_code"].as_i64() == Some(1)),
        "only failed commands: {failures:?}"
    );
    assert!(
        failures.iter().any(|entry| entry["command"] == "false"),
        "the failed command is in the ledger: {failures:?}"
    );
    fixture.close()
}

#[test]
fn help_lists_topics_and_explains_one() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // The README promises `help` and `help filter` from the quick start, which
    // auto mode has to route to the shell rather than to the POSIX engine.
    let output = native(&fixture, "help --topics")?;
    assert_success(&output);
    let topics = stdout(&output);
    for topic in ["filter", "ls", "git", "variables", "journal"] {
        let listed = topics.lines().any(|line| line == topic);
        assert_eq!(listed, topic != "journal", "help lists {topic}: {topics}");
    }
    let output = command(&fixture)?
        .args(["-c", "help filter"])
        .run()
        .map_err(io::Error::other)?;
    assert_success(&output);
    let explanation = stdout(&output);
    assert!(
        explanation.contains("filter — Keep records matching a condition"),
        "{explanation}"
    );
    fixture.close()
}

#[test]
fn quick_start() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = native(&fixture, "ps | filter cpu > 20.0 | @table")?;
    assert_success(&output);

    fixture.create_file("hello.fsh", b"echo \"hello from a script\"\n")?;
    let script = fixture.workspace().join("hello.fsh");
    let output = command(&fixture)?
        .arg(script.as_os_str())
        .run()
        .map_err(io::Error::other)?;
    assert_success(&output);
    assert_eq!(stdout(&output), "hello from a script\n");

    fixture.create_file("legacy.sh", b"echo legacy\n")?;
    let script = fixture.workspace().join("legacy.sh");
    let output = command(&fixture)?
        .arg("--posix")
        .arg(script.as_os_str())
        .run()
        .map_err(io::Error::other)?;
    assert_success(&output);
    assert_eq!(stdout(&output), "legacy\n");
    fixture.close()
}
