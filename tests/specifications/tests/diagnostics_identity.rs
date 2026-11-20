// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A diagnostic keeps its code, class, severity, labels and record across
//! stages, functions, `source` and redirections. `$last_error` holds the same
//! record the catch binding receives.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use std::io;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn assert_output(output: &ProcessOutput, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.capture.stdout), stdout);
    assert_eq!(String::from_utf8_lossy(&output.capture.stderr), stderr);
}

#[test]
fn a_caught_engine_error_keeps_its_code_labels_and_record() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "try { let r = 1 / 0 } catch |e| { echo $e.code; echo $e.labels }; \
             echo $last_error.code $last_error.name $last_error.class; \
             echo sev=$last_error.severity; echo status=$last_error.status; \
             echo $err.code",
        ])
        .run()
        .expect("caught division by zero");
    assert_output(
        &output,
        0,
        "FSH-MATH-001\n\
         [{\"column\":15,\"column_utf16\":15,\"length\":5,\"line\":1,\"offset\":14,\
         \"source\":\"<command-line>\",\"style\":\"primary\",\"text\":null}]\n\
         FSH-MATH-001 DivisionByZero engine\n\
         sev=error\n\
         status=\n\
         FSH-MATH-001\n",
        "",
    );
    fixture.close()
}

#[test]
fn a_sourced_file_names_itself_in_the_label() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("bad.fsh", b"let r = 1 / 0\n")?;
    let path = fixture.workspace().join("bad.fsh");
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "try { source \"bad.fsh\" } catch |e| { echo $e.code; echo $e.labels }",
        ])
        .run()
        .expect("failure in a sourced file");
    let expected = format!(
        "FSH-MATH-001\n\
         [{{\"column\":9,\"column_utf16\":9,\"length\":5,\"line\":1,\"offset\":8,\
         \"source\":\"{}\",\"style\":\"primary\",\"text\":null}}]\n",
        path.display()
    );
    assert_output(&output, 0, &expected, "");
    fixture.close()
}

#[test]
fn a_function_arity_error_is_an_engine_diagnostic() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "try { fn add(a, b) { echo body }; add 1 } catch |e| { echo $e.code $e.name $e.class }",
        ])
        .run()
        .expect("arity failure");
    assert_output(&output, 0, "FSH-TYPE-002 ArgCountMismatch engine\n", "");
    fixture.close()
}

#[test]
fn stray_control_flow_is_one_engine_diagnostic_wherever_it_surfaces() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (script, stderr) in [
        (
            "break",
            "<command-line>:1:1: error[FSH-RT-005]: stray `break` at top level\n  help: `break` and `continue` only work inside a `for` or `while` loop\n",
        ),
        (
            "echo -n\nreturn 3",
            "<command-line>:2:1: error[FSH-RT-005]: stray `return` at top level\n  help: `return` ends a function; to end a script, use `exit`\n",
        ),
        (
            "echo -n\nif true { break }",
            "<command-line>:2:11: error[FSH-RT-005]: stray `break` at top level\n  help: `break` and `continue` only work inside a `for` or `while` loop\n",
        ),
        (
            "fn f() { continue }\nf",
            "<command-line>:1:10: error[FSH-RT-005]: stray `continue` in function\n  \
             <command-line>:2:1: in this call to `f`\n  \
             help: `break` and `continue` only work inside a `for` or `while` loop\n",
        ),
    ] {
        let output = command(&fixture)?
            .args(["--native", "-c", script])
            .run()
            .expect("stray control flow");
        assert_output(&output, 1, "", stderr);
    }
    fixture.close()
}

#[test]
fn a_stage_that_reads_text_passes_upstream_diagnostics_through() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", "cat missing.txt | string upper"])
        .run()
        .expect("upstream failure");
    assert_output(
        &output,
        0,
        "\n",
        "<command-line>:1:1: error[FSH-IO-001]: cat: missing.txt: No such file or directory\n",
    );
    fixture.close()
}

#[test]
fn a_planner_error_is_caught_with_its_field_label() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "try { ls | sort sise } catch |e| { echo $e.code $e.name; echo $e.labels }",
        ])
        .run()
        .expect("planner failure");
    assert_output(
        &output,
        0,
        "FSH-PIPE-004 UnknownField\n\
         [{\"column\":17,\"column_utf16\":17,\"length\":4,\"line\":1,\"offset\":16,\
         \"source\":\"<command-line>\",\"style\":\"primary\",\
         \"text\":null}]\n",
        "",
    );
    fixture.close()
}

#[test]
fn a_diagnostic_merged_into_stdout_is_compact_data() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", "definitely_not_a_command 2>&1"])
        .run()
        .expect("redirected diagnostic");
    assert_output(
        &output,
        127,
        "<command-line>:1:1: error[FSH-EXEC-001]: definitely_not_a_command: command not found\n",
        "",
    );
    fixture.close()
}

#[test]
fn stderr_text_and_a_stage_diagnostic_share_one_destination() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "/bin/sh -c 'printf before >&2' | definitely_not_a_command",
        ])
        .run()
        .expect("stderr and diagnostic");
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert!(output.capture.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    assert!(stderr.ends_with("before"), "{stderr}");
    assert_eq!(
        stderr
            .matches("definitely_not_a_command: command not found")
            .count(),
        1,
        "{stderr}"
    );
    fixture.close()
}

#[test]
fn try_status_hands_the_exact_command_diagnostic_to_catch() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "try --status { definitely_missing } catch |e| { \
             echo $e.code $e.name $e.class $e.status; \
             echo $e.labels; \
             echo $last_error.code $last_error.status }",
        ])
        .run()
        .expect("caught command failure");
    assert_output(
        &output,
        0,
        "FSH-EXEC-001 CommandNotFound command 127\n\
         [{\"column\":16,\"column_utf16\":16,\"length\":18,\"line\":1,\"offset\":15,\
         \"source\":\"<command-line>\",\"style\":\"primary\",\"text\":null}]\n\
         FSH-EXEC-001 127\n",
        "",
    );
    fixture.close()
}

#[test]
fn a_finally_failure_keeps_the_original_diagnostic_as_the_cause() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "try { try { let x = 1 / 0 } finally { let y = 2 / 0 } } \
             catch |e| { echo $e.code; echo $e.cause.code }",
        ])
        .run()
        .expect("cleanup failure");
    assert_output(&output, 0, "FSH-MATH-001\nFSH-MATH-001\n", "");
    fixture.close()
}

#[test]
fn last_error_is_reserved_against_unset_and_export() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "try { unset last_error } catch |e| { echo $e.code }; \
             try { export err=1 } catch |e| { echo $e.code }",
        ])
        .run()
        .expect("reserved variable");
    assert_output(&output, 0, "FSH-SCOPE-003\nFSH-SCOPE-003\n", "");
    fixture.close()
}
