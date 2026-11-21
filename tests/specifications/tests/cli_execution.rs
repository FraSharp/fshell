//! Actual binary startup, frontend dispatch, diagnostics and observable effects.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ExecutionLimits, ProcessCommand, ProcessOutput};
use std::io;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn assert_output(output: &ProcessOutput, code: i32, stdout: &[u8], stderr: &[u8]) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(output.capture.stdout, stdout, "{output:?}");
    assert_eq!(output.capture.stderr, stderr, "{output:?}");
}

#[test]
fn native_command_prints_the_value_and_uses_success_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", "2 + 3 * 4"])
        .run()
        .expect("native command execution");
    assert_output(&output, 0, b"14\n", b"");
    fixture.close()
}

#[test]
fn native_declaration_is_silent() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", "let answer = 42"])
        .run()
        .expect("native declaration");
    assert_output(&output, 0, b"", b"");
    fixture.close()
}

#[test]
fn posix_exit_stops_the_script_and_preserves_the_requested_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            "printf 'before\n'; exit 37; printf 'after\n'",
        ])
        .run()
        .expect("POSIX exit execution");
    assert_output(&output, 37, b"before\n", b"");
    fixture.close()
}

#[test]
fn posix_script_file_substitutes_an_alias_on_the_lines_after_its_definition() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let file = fixture.create_file(
        "alias.sh",
        b"#!/bin/sh\nalias greet='echo hi'\ngreet there\n",
    )?;
    let output = command(&fixture)?
        .args(["--posix"])
        .arg(file)
        .run()
        .expect("POSIX script execution");
    assert_output(&output, 0, b"hi there\n", b"");
    fixture.close()
}

#[test]
fn posix_script_file_ends_at_a_special_builtin_error_with_its_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let file = fixture.create_file(
        "shift.sh",
        b"#!/bin/sh\ntrap 'echo bye' EXIT\nshift not-a-number\necho after\n",
    )?;
    let output = command(&fixture)?
        .args(["--posix"])
        .arg(file)
        .run()
        .expect("POSIX script execution");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(output.capture.stdout, b"bye\n", "{output:?}");
    assert!(!output.capture.stderr.is_empty(), "{output:?}");
    fixture.close()
}

#[test]
fn posix_exit_handler_output_does_not_replace_the_exiting_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            "set +e; trap 'printf \"<%s>\" \"$?\"; false' EXIT; printf body; exit 23; printf wrong",
        ])
        .run()
        .expect("exit handler");
    assert_output(&output, 23, b"body<23>", b"");
    fixture.close()
}

#[test]
fn posix_exit_inside_the_exit_handler_overrides_the_process_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            "trap 'printf trap; exit 17; printf wrong' EXIT; printf before; exit 23",
        ])
        .run()
        .expect("handler exit");
    assert_output(&output, 17, b"beforetrap", b"");
    fixture.close()
}

#[test]
fn posix_redirected_return_preserves_file_bytes_and_restores_caller_stdout() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?.args(["--posix", "-c", "set +e; printf before; f() { { printf out; printf err >&2; return 19; } > out 2>&1; }; f; printf '<%s>' \"$?\""]).run().expect("redirected return");
    assert_output(&output, 0, b"before<19>", b"");
    assert_eq!(fixture.read_file("out")?, b"outerr");
    fixture.close()
}

#[test]
fn posix_errexit_retains_output_and_runs_the_exit_handler_with_failure_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            "set -e; trap 'printf \"<%s>\" \"$?\"' EXIT; printf before; false; printf wrong",
        ])
        .run()
        .expect("errexit handler");
    assert_output(&output, 1, b"before<1>", b"");
    fixture.close()
}

#[test]
fn assignment_publishes_the_substitution_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (script, expected) in [
        ("x=$(false); echo $?", b"1\n".as_slice()),
        ("x=$(true); echo $?", b"0\n".as_slice()),
        ("x=$(sh -c 'exit 3'); echo $?", b"3\n".as_slice()),
    ] {
        let output = command(&fixture)?
            .args(["--native", "-c", script])
            .run()
            .expect("substitution status");
        assert_output(&output, 0, expected, b"");
    }
    fixture.close()
}

#[test]
fn native_structured_output_uses_json_at_process_boundaries() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.txt", b"")?;

    for script in ["ls > out; /usr/bin/head -1 out", "ls | /usr/bin/head -1"] {
        let output = command(&fixture)?
            .args(["--native", "-c", script])
            .run()
            .expect("structured boundary");
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.capture.stdout);
        assert!(stdout.contains("\"name\""), "{output:?}");
        assert!(!stdout.contains("\"type\":\"Map\""), "{output:?}");
    }
    fixture.close()
}

#[test]
fn captured_diagnostics_are_not_coloured() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for script in ["no_such_command_xyz", "let x ="] {
        let output = command(&fixture)?
            .args(["--native", "-c", script])
            .run()
            .expect("diagnostic run");
        assert!(!output.capture.stderr.is_empty(), "{output:?}");
        assert!(
            !output
                .capture
                .stderr
                .windows(2)
                .any(|window| window == b"\x1b["),
            "captured stderr contained ANSI escapes: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn native_stderr_duplication_preserves_order_bytes_and_destination() -> io::Result<()> {
    let fixture = ShellFixture::new()?;

    let merged = command(&fixture)?
        .args([
            "--native",
            "-c",
            "sh -c 'echo o; echo e >&2' 2>&1 | cat | cat",
        ])
        .run()
        .expect("merged stderr");
    assert_output(&merged, 0, b"o\ne\n", b"");

    let original_stdout = command(&fixture)?
        .args(["--native", "-c", "sh -c 'echo o; echo e >&2' 2>&1 > out"])
        .run()
        .expect("stderr before stdout redirect");
    assert_output(&original_stdout, 0, b"e\n", b"");
    assert_eq!(fixture.read_file("out")?, b"o\n");

    let separate = command(&fixture)?
        .args([
            "--native",
            "-c",
            "sh -c 'printf o; printf e >&2' > separate.out 2> separate.err",
        ])
        .run()
        .expect("separate redirects");
    assert_output(&separate, 0, b"", b"");
    assert_eq!(fixture.read_file("separate.out")?, b"o");
    assert_eq!(fixture.read_file("separate.err")?, b"e");

    let stdout_to_stderr = command(&fixture)?
        .args(["--native", "-c", "sh -c 'printf o' 1>&2; echo done"])
        .run()
        .expect("stdout to stderr");
    assert_output(&stdout_to_stderr, 0, b"done\n", b"o");

    let captured = command(&fixture)?
        .args([
            "--native",
            "-c",
            "x=$(sh -c 'echo o; echo e >&2' 2>&1); printf '[%s]' \"$x\"",
        ])
        .run()
        .expect("captured merge");
    assert_output(&captured, 0, b"[o\ne]", b"");

    fixture.close()
}

#[test]
fn native_exec_leaves_the_shell_with_the_command_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;

    let replaced = command(&fixture)?
        .args(["--native", "-c", "exec sh -c 'exit 5'; echo after"])
        .run()
        .expect("exec replacement");
    assert_eq!(replaced.status.code(), Some(5), "{replaced:?}");
    assert_eq!(replaced.capture.stdout, b"");
    assert_eq!(replaced.capture.stderr, b"");

    let piped = command(&fixture)?
        .args(["--native", "-c", "exec echo hi | cat; echo after"])
        .run()
        .expect("exec in a pipeline");
    assert_eq!(piped.status.code(), Some(0), "{piped:?}");
    assert_eq!(piped.capture.stdout, b"hi\nafter\n");

    let captured = command(&fixture)?
        .args([
            "--native",
            "-c",
            "x=$(exec sh -c 'exit 5'); echo \"sub:$?\"",
        ])
        .run()
        .expect("exec in a capture");
    assert_eq!(captured.status.code(), Some(0), "{captured:?}");
    assert_eq!(captured.capture.stdout, b"sub:5\n");

    fixture.close()
}

#[test]
fn native_source_failure_is_a_status_not_a_fatal_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("empty.fsh", b"")?;

    let failed = command(&fixture)?
        .args(["--native", "-c", "source missing; echo \"after:$?\""])
        .run()
        .expect("source failure");
    assert_eq!(failed.status.code(), Some(0), "{failed:?}");
    assert_eq!(failed.capture.stdout, b"after:1\n");
    assert!(
        String::from_utf8_lossy(&failed.capture.stderr).contains("missing"),
        "{failed:?}"
    );

    let recovered = command(&fixture)?
        .args(["--native", "-c", "source missing || echo fallback"])
        .run()
        .expect("source recovery");
    assert_eq!(recovered.status.code(), Some(0), "{recovered:?}");
    assert_eq!(recovered.capture.stdout, b"fallback\n");

    let empty = command(&fixture)?
        .args(["--native", "-c", "source ./empty.fsh; echo \"after:$?\""])
        .run()
        .expect("empty source");
    assert_eq!(empty.status.code(), Some(0), "{empty:?}");
    assert_eq!(empty.capture.stdout, b"after:0\n");
    assert_eq!(empty.capture.stderr, b"");

    fixture.close()
}

#[test]
fn native_math_error_has_a_structured_diagnostic_and_nonzero_status() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "--error-format", "json", "-c", "9 / 0"])
        .run()
        .expect("native error execution");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"");
    let error: serde_json::Value =
        serde_json::from_slice(&output.capture.stderr).expect("one structured diagnostic");
    assert_eq!(error["code"], "FSH-MATH-001");
    assert_eq!(error["category"], "arithmetic");
    assert_eq!(error["message"], "division by zero");
    assert!(
        !error["labels"]
            .as_array()
            .expect("diagnostic labels")
            .is_empty()
    );
    fixture.close()
}

#[test]
fn malformed_native_declaration_is_not_reinterpreted_as_a_posix_command() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--error-format", "json", "-c", "let answer ="])
        .run()
        .expect("malformed native input");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"");
    let error: serde_json::Value =
        serde_json::from_slice(&output.capture.stderr).expect("one parse diagnostic");
    assert_eq!(error["code"], "FSH-PARSE-003");
    fixture.close()
}

#[test]
fn native_file_execution_preserves_spaced_and_empty_positional_arguments() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let file = fixture.create_file("arguments.fsh", b"echo \"$1\"; echo \"$2\"\n")?;
    let output = command(&fixture)?
        .arg("--native")
        .arg(file)
        .args(["a b", ""])
        .run()
        .expect("native script execution");
    assert_output(&output, 0, b"a b\n\n", b"");
    fixture.close()
}

/// Capability modules resolve by member access, not through variables a
/// script would see and a command would not.
#[test]
fn a_script_and_a_command_see_the_same_capability_modules() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let program = "let n = net.all; echo $n\n\
                   try { echo $net } catch |e| { echo net-unbound }\n\
                   try { echo $process } catch |e| { echo process-unbound }\n";
    let file = fixture.create_file("modules.fsh", program.as_bytes())?;
    let expected = b"Capability(NetworkAll)\nnet-unbound\nprocess-unbound\n";
    let script = command(&fixture)?
        .arg("--native")
        .arg(file)
        .run()
        .expect("native script execution");
    assert_output(&script, 0, expected, b"");
    let inline = command(&fixture)?
        .args(["--native", "-c", program])
        .run()
        .expect("native command execution");
    assert_output(&inline, 0, expected, b"");
    fixture.close()
}

#[test]
fn posix_shebang_selects_the_file_frontend_without_a_mode_flag() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let file = fixture.create_file("script.sh", b"#!/bin/sh\nprintf 'shebang-ok\\n'\n")?;
    let trace = fixture.workspace().join("routing");
    let output = command(&fixture)?
        .env("FSH_ENGINE_TRACE", &trace)
        .arg(file)
        .run()
        .expect("shebang script execution");
    assert_output(&output, 0, b"shebang-ok\n", b"");
    assert_eq!(
        fixture.read_file("routing")?,
        b"engine=posix reason=posix-shebang\n"
    );
    fixture.close()
}

#[test]
fn a_shebang_names_the_frontend_that_runs_the_file() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (name, body, stdout, routing) in [
        (
            "bash.sh",
            &b"#!/bin/bash\nprintf 'bash-ok\\n'\n"[..],
            &b"bash-ok\n"[..],
            &b"engine=posix reason=posix-shebang\n"[..],
        ),
        (
            "native.fsh",
            &b"#!/usr/bin/env fsh\nlet answer = 42\necho $answer\n"[..],
            &b"42\n"[..],
            &b"engine=native reason=native-safe\n"[..],
        ),
    ] {
        let file = fixture.create_file(name, body)?;
        let trace = format!("routing-{name}");
        let output = command(&fixture)?
            .env("FSH_ENGINE_TRACE", fixture.workspace().join(&trace))
            .arg(file)
            .run()
            .expect("shebang script execution");
        assert_output(&output, 0, stdout, b"");
        assert_eq!(fixture.read_file(&trace)?, routing, "{name}");
    }
    fixture.close()
}

/// A script file reaches its arguments as `$1`, `$2` in the native language,
/// and a POSIX island in it sees the same values as bindings.
#[test]
fn a_native_script_file_passes_its_arguments_to_its_posix_islands() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let file = fixture.create_file(
        "arguments.fsh",
        b"let first = $1\nlet second = $2\nlet count = 42\n\
          sh {\n    test \"$first\" = foo\n    test \"$second\" = bar\n    \
          printf 'ARGS_VERIFIED:%s:%s:%s\\n' \"$first\" \"$second\" \"$count\"\n}\n",
    )?;
    let output = command(&fixture)?
        .arg(file)
        .args(["foo", "bar"])
        .run()
        .expect("native script execution");
    assert_output(&output, 0, b"ARGS_VERIFIED:foo:bar:42\n", b"");
    fixture.close()
}

#[test]
fn auto_mode_keeps_native_safe_input_in_the_native_frontend() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let trace = fixture.workspace().join("routing");
    let output = command(&fixture)?
        .env("FSH_ENGINE_TRACE", trace)
        .args(["-c", "let answer = 42; echo $answer"])
        .run()
        .expect("auto native execution");
    assert_output(&output, 0, b"42\n", b"");
    assert_eq!(
        fixture.read_file("routing")?,
        b"engine=native reason=native-safe\n"
    );
    fixture.close()
}

#[test]
fn posix_fallback_is_decided_before_any_side_effect_executes() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let trace = fixture.workspace().join("routing");
    let script = "printf 'once\\n' >> effect; for value in one; do printf '%s\\n' \"$value\"; done";
    let output = command(&fixture)?
        .env("FSH_ENGINE_TRACE", trace)
        .args(["-c", script])
        .run()
        .expect("auto POSIX execution");
    assert_output(&output, 0, b"one\n", b"");
    assert_eq!(
        fixture.read_file("effect")?,
        b"once\n",
        "dispatch must not execute the prefix twice"
    );
    assert_eq!(
        fixture.read_file("routing")?,
        b"engine=posix reason=shell-syntax\n"
    );
    fixture.close()
}

#[test]
fn posix_read_consumes_explicit_stdin_without_losing_internal_spaces() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            "read -r value; printf '[%s]\\n' \"$value\"",
        ])
        .stdin(b"alpha  beta\n".to_vec())
        .run()
        .expect("POSIX stdin execution");
    assert_output(&output, 0, b"[alpha  beta]\n", b"");
    assert_eq!(output.capture.stdin_written, b"alpha  beta\n".len());
    fixture.close()
}

#[test]
fn posix_redirection_keeps_stdout_stderr_and_file_effects_distinct() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            "printf 'file' > effect; printf 'out'; printf 'err' >&2",
        ])
        .run()
        .expect("POSIX redirection execution");
    assert_output(&output, 0, b"out", b"err");
    assert_eq!(fixture.read_file("effect")?, b"file");
    fixture.close()
}

#[test]
fn empty_command_exits_without_entering_interactive_startup() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["-c", ""])
        .run()
        .expect("empty command execution");
    assert_output(&output, 0, b"", b"");
    assert!(!fixture.state().join("history.db").exists());
    fixture.close()
}

#[test]
fn each_command_sees_its_own_inherited_environment() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for path in ["/usr/bin:/bin", "/bin:/usr/bin"] {
        let output = command(&fixture)?
            .env("PATH", path)
            .args(["--posix", "-c", "printf '%s' \"$PATH\""])
            .run()
            .expect("PATH report");
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(
            output.capture.stdout.starts_with(path.as_bytes()),
            "a command must not inherit an earlier invocation's PATH: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn a_function_call_used_as_a_value_yields_the_returned_value() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let script = r#"
fn inc(x) { $x + 1 }
fn pair() { return [1, 2] }
fn noisy() { echo body; 5 }
let i = 0
while $i < 3 { i = inc($i) }
let n = inc 3
let p = pair
let v = noisy
let captured = $| noisy |
echo "i={i} n={n} sum={n + 1} p={p} v={v} captured={captured}"
"#;
    let output = command(&fixture)?
        .args(["--native", "-c", script])
        .run()
        .expect("function values");
    assert_output(
        &output,
        0,
        b"body\ni=3 n=4 sum=5 p=1\n2 v=5 captured=body\n5\n",
        b"",
    );
    fixture.close()
}

#[test]
fn a_filter_command_first_in_a_pipeline_reads_the_shells_standard_input() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (script, expected) in [
        ("cat", "3\n1\n2\n"),
        ("head -n 1", "3\n"),
        ("tail -n 1", "2\n"),
        ("sort -r", "3\n2\n1\n"),
        ("cat | count", "3\n"),
        ("count", "3\n"),
        ("limit 1", "3\n"),
        ("mark 1", "3\n> 1\n2\n"),
        ("@json | count", "3\n"),
    ] {
        let output = command(&fixture)?
            .args(["--native", "-c", script])
            .stdin(b"3\n1\n2\n".to_vec())
            .run()
            .expect("filter over standard input");
        assert_output(&output, 0, expected.as_bytes(), b"");
    }
    fixture.close()
}

#[test]
fn a_reactive_cell_holds_its_first_value_once_declared() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("one.txt", b"1")?;
    fixture.create_file("two.txt", b"2")?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "$= files = ls | count\n$= polled = every 1h { ls | count }\necho $files $polled",
        ])
        .run()
        .expect("reactive cell declaration");
    assert_output(&output, 0, b"[2] [2]\n", b"");
    fixture.close()
}

#[test]
fn binding_the_environment_map_is_refused_not_silently_lost() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for script in ["let env = \"prod\"", "let env = 1\nenv = 2", "env += 1"] {
        let output = command(&fixture)?
            .args(["--native", "--error-format", "compact", "-c", script])
            .run()
            .expect("binding env");
        assert_eq!(output.status.code(), Some(1), "{script}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.capture.stderr)
                .contains("`env` is the shell's environment"),
            "{script}: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn a_value_that_breaks_a_declared_type_is_a_type_constraint_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (script, message) in [
        (
            "let port: Int = \"8080\"",
            "`port`: expected `Int`, found `String`",
        ),
        (
            "let cfg: { host: String, .. } = {port: 1}",
            "`cfg`: missing field `host`",
        ),
        (
            "fn add(a: Int, b: Int) -> Int { return a + b }\nadd 1 \"two\"",
            "argument `b` of `add`: expected `Int`, found `String`",
        ),
    ] {
        let output = command(&fixture)?
            .args(["--native", "--error-format", "json", "-c", script])
            .run()
            .expect("type constraint violation");
        assert_eq!(output.status.code(), Some(1), "{script}: {output:?}");
        let error: serde_json::Value =
            serde_json::from_slice(&output.capture.stderr).expect("one structured diagnostic");
        assert_eq!(error["code"], "FSH-TYPE-003", "{script}: {error}");
        assert_eq!(error["message"], message, "{script}: {error}");
    }
    fixture.close()
}

#[test]
fn a_type_mismatch_names_the_types_not_the_values() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "--error-format",
            "json",
            "-c",
            "let total = 10 + \"apples\"",
        ])
        .run()
        .expect("type mismatch");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: serde_json::Value =
        serde_json::from_slice(&output.capture.stderr).expect("one structured diagnostic");
    assert_eq!(error["message"], "cannot add `String` to `Int`", "{error}");
    assert_eq!(
        error["help"], "to join text, interpolate both values: `\"{a}{b}\"`",
        "{error}"
    );
    fixture.close()
}

#[test]
fn deep_recursion_completes_and_runaway_recursion_is_an_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "fn r(n) { if $n == 0 { return 0 }; let m = r ($n - 1); return $m + 1 }\nlet x = r 3000\necho $x",
        ])
        .run()
        .expect("deep recursion");
    assert_output(&output, 0, b"3000\n", b"");
    let output = command(&fixture)?
        .args(["--native", "-c", "fn r(n) { r ($n + 1) }\nr 0"])
        .run()
        .expect("runaway recursion");
    assert_ne!(output.status.code(), Some(0), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.capture.stderr).contains("nested more than"),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn deep_posix_recursion_completes_and_runaway_recursion_is_an_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            "i=0; f() { i=$((i + 1)); [ $i -lt 2000 ] && f; }; f; echo $i",
        ])
        .run()
        .expect("deep POSIX recursion");
    assert_output(&output, 0, b"2000\n", b"");
    let output = command(&fixture)?
        .args(["--posix", "-c", "f() { f; }; f; echo after"])
        .run()
        .expect("runaway POSIX recursion");
    assert_ne!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.capture.stderr).contains("nested more than"),
        "{output:?}"
    );
    fixture.close()
}

/// A call costs the same at any depth. Recursing 9500 deep took about 3 s in a
/// debug build while lookups walked every enclosing call frame; it takes about
/// 0.25 s now, so the 2 s deadline leaves eight times the headroom for load.
#[test]
fn a_deep_posix_recursion_costs_the_same_per_call_as_a_shallow_one() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .limits(ExecutionLimits {
            deadline: std::time::Duration::from_secs(2),
            ..ExecutionLimits::default()
        })
        .args([
            "--posix",
            "-c",
            "i=0; f() { i=$((i + 1)); [ $i -lt 9500 ] && f; }; f; echo $i",
        ])
        .run()
        .expect("deep POSIX recursion within the deadline");
    assert_output(&output, 0, b"9500\n", b"");
    fixture.close()
}

#[test]
fn a_non_utf8_argument_is_a_usage_error() -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", "1"])
        .arg(std::ffi::OsStr::from_bytes(b"\xff"))
        .run()
        .expect("non-UTF-8 argument");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    assert!(stderr.contains("invalid UTF-8"), "{output:?}");
    fixture.close()
}

#[test]
fn a_native_value_is_never_globbed_or_brace_expanded() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("f.txt", b"")?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "let s = '{a,b}'\nlet g = '*.txt'\nlet t = '~/x'\n/usr/bin/printf '%s|' $s $g $t {a,b}'*' *.txt\necho\nfor c in s { /usr/bin/printf '[%s]' $c }\necho\nfor i in {1..7..3} { /usr/bin/printf '%s ' $i }",
        ])
        .run()
        .expect("native expansion");
    assert_output(
        &output,
        0,
        b"{a,b}|*.txt|~/x|a*|b*|f.txt|\n[{][a][,][b][}]\n1 4 7 ",
        b"",
    );
    fixture.close()
}

#[test]
fn every_body_publishes_statement_status_and_honours_errexit() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (program, code, stdout) in [
        ("let b = /bin/sh -c 'exit 3'\necho $?", 0, &b"3\n"[..]),
        (
            "fn f { /bin/sh -c 'exit 4' }\nlet x = f\necho $?",
            0,
            b"4\n",
        ),
        ("if true { false; echo $? }", 0, b"1\n"),
        ("for i in [1] { false && true; echo $? }", 0, b"1\n"),
        ("set -e\nif true { false; echo no }\necho no", 1, b""),
        ("set -e\nfn f { false; echo no }\nf\necho no", 1, b""),
        ("set -e\nlet x = /bin/sh -c 'exit 2'\necho no", 2, b""),
        (
            "set -e\nfor i in [1] { true && /bin/sh -c 'exit 3'; echo no }\necho no",
            3,
            b"",
        ),
        (
            "set -e\nfor i in [1] { false && true }\nfalse || true\necho yes",
            0,
            b"yes\n",
        ),
        ("sh { exit 3 } || echo handled\necho $?", 0, b"handled\n0\n"),
        ("sh { false }\necho after=$?", 0, b"after=1\n"),
        ("set -e\nsh { exit 3 }\necho no", 3, b""),
    ] {
        let output = command(&fixture)?
            .args(["--native", "-c", program])
            .run()
            .expect(program);
        assert_eq!(output.status.code(), Some(code), "{program}: {output:?}");
        assert_eq!(output.capture.stdout, stdout, "{program}: {output:?}");
    }
    fixture.close()
}

#[test]
fn every_config_reload_runs_the_init_script_again() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    std::fs::write(
        fixture.config().join("init.fsh"),
        "FSH_PROMPT = \"custom>\"\n",
    )?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "config reload\necho \"1: $FSH_PROMPT\"\nconfig reload\necho \"2: $FSH_PROMPT\"",
        ])
        .run()
        .expect("config reload");
    assert_eq!(
        output.capture.stdout, b"1: custom>\n2: custom>\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn exit_hooks_run_when_a_command_or_script_ends() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("script.fsh", b"on exit { echo bye }\necho hi\n")?;
    for (args, code, stdout) in [
        (
            vec!["--native", "-c", "on exit { echo bye }\necho hi"],
            0,
            &b"hi\nbye\n"[..],
        ),
        (vec!["--native", "-c", "on exit { exit 5 }\nexit 2"], 5, b""),
        (vec!["script.fsh"], 0, b"hi\nbye\n"),
        (
            vec![
                "--native",
                "-c",
                "on sigusr1 { echo got; return; echo no }\n/bin/kill -USR1 $$\n/bin/sleep 0.5\necho end",
            ],
            0,
            b"got\nend\n",
        ),
        (
            vec![
                "--native",
                "-c",
                "on sigusr1 { exit 4 }\non exit { echo cleanup }\n/bin/kill -USR1 $$\n/bin/sleep 2\necho no",
            ],
            4,
            b"cleanup\n",
        ),
    ] {
        let output = command(&fixture)?.args(&args).run().expect("exit hooks");
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        assert_eq!(output.capture.stdout, stdout, "{args:?}: {output:?}");
    }
    fixture.close()
}

#[test]
fn every_runs_its_body_as_a_loop_body() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "let n = 0\nevery 1s { n += 1; /bin/sh -c 'exit 3'; echo \"tick $n rc=$?\"; if n == 2 { break } }\necho done $n",
        ])
        .run()
        .expect("every");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        output.capture.stdout, b"tick 1 rc=3\ntick 2 rc=3\ndone 2\n",
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn non_ascii_identifiers_are_values_not_commands() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "let 日本 = 2\nlet x = 日本 * 3\nlet é = {a: 5}\nlet y = é.a\necho $x $y",
        ])
        .run()
        .expect("non-ASCII identifiers");
    assert_output(&output, 0, b"6 5\n", b"");
    fixture.close()
}

#[test]
fn a_variable_name_ends_where_posix_ends_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "args.fsh",
        b"echo \"[$1x]\" $10x $name-$ver \"$name-$ver\"\n",
    )?;
    let output = command(&fixture)?
        .args(["args.fsh", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j"])
        .env("name", "app")
        .env("ver", "1.0")
        .run()
        .expect("variable names");
    assert_output(&output, 0, b"[ax] a0x app-1.0 app-1.0\n", b"");
    fixture.close()
}

#[test]
fn native_operator_patterns_and_replacements_are_expanded_words() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "let pre = \"/a/\"\nlet p = \"/a/b\"\nlet o = \"foo\"\nlet m = \"foo bar\"\nlet x = \"a.b.c\"\nlet s = \"a*b\"\necho ${p#$pre} ${m/$o/X} ${m/o/$o} ${x%\".\"*} ${x%%.*} ${x//./-} ${s#\"a*\"} ${s#a\\*} ${s#a*}",
        ])
        .run()
        .expect("operator words");
    assert_output(&output, 0, b"b X bar ffooo bar a.b a a-b-c b b *b\n", b"");
    fixture.close()
}

#[test]
fn a_leading_minus_in_a_value_negates_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "let y = 3\nlet a = -y\nlet b = -(5)\nlet c = -$y\nlet d = -(2.5)\necho $a $b $c $d (2 * -y)\nls -d /",
        ])
        .run()
        .expect("negation");
    assert_output(&output, 0, b"-3 -5 -3 -2.5 -6\n/\n", b"");
    fixture.close()
}

#[test]
fn ansi_c_byte_escapes_form_utf8_text_in_both_engines() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (engine, program) in [
        (
            "--native",
            "let s = $'\\xe2\\x82\\xac \\101\\u00e9'\necho $s",
        ),
        ("--posix", "printf '%s\\n' $'\\xe2\\x82\\xac \\101\\u00e9'"),
    ] {
        let output = command(&fixture)?
            .args([engine, "-c", program])
            .run()
            .expect("ANSI-C text");
        assert_output(&output, 0, "€ Aé\n".as_bytes(), b"");
    }
    fixture.close()
}

#[test]
fn posix_subshells_inherit_functions_readonly_names_and_ignored_traps() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (program, stdout) in [
        ("f() { echo hi; }; (f)", &b"hi\n"[..]),
        ("f() { echo bg; }; f & wait", b"bg\n"),
        (
            "readonly r=1; (r=2; echo no) 2>/dev/null; echo done",
            b"done\n",
        ),
        ("trap '' INT; (trap)", b"trap -- '' INT\n"),
    ] {
        let output = command(&fixture)?
            .args(["--posix", "-c", program])
            .run()
            .expect(program);
        assert_eq!(output.capture.stdout, stdout, "{program}: {output:?}");
    }
    fixture.close()
}

#[test]
fn command_operands_name_dollar_zero_and_the_positionals() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("args.sh", b"echo \"[$0][$1][$#]\"\n")?;
    for (args, stdout) in [
        (
            vec!["--posix", "-c", "echo \"[$0][$1][$#]\"", "a", "b", "c"],
            &b"[a][b][2]\n"[..],
        ),
        (
            vec!["--native", "-c", "echo \"[$0][$1][$#]\"", "a", "b", "c"],
            b"[a][b][2]\n",
        ),
        (vec!["--posix", "args.sh", "x"], b"[args.sh][x][1]\n"),
    ] {
        let output = command(&fixture)?.args(&args).run().expect("operands");
        assert_eq!(output.capture.stdout, stdout, "{args:?}: {output:?}");
    }
    fixture.close()
}

#[test]
fn a_here_document_expands_substitutions_and_joins_continued_lines() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "heredoc.sh",
        b"x=1\ncat <<E\n$(printf '%s\\n' \"a\nb\")\nc\\\nd \"q\" \\$x $x \\\\ $((x + 1))\nE\n",
    )?;
    let output = command(&fixture)?
        .args(["--posix", "heredoc.sh"])
        .run()
        .expect("here-document");
    assert_output(&output, 0, b"a\nb\ncd \"q\" $x 1 \\ 2\n", b"");
    fixture.close()
}

#[test]
fn printf_writes_bytes_and_fails_on_an_unreadable_number_in_both_engines() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for engine in ["--native", "--posix"] {
        let output = command(&fixture)?
            .args([
                engine,
                "-c",
                "printf '\\101\\377|%*d|%e|%d\\n' 4 7 1000 12x",
            ])
            .run()
            .expect("printf");
        assert_eq!(output.status.code(), Some(1), "{engine}: {output:?}");
        assert_eq!(
            output.capture.stdout, b"A\xff|   7|1.000000e+03|12\n",
            "{engine}: {output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.capture.stderr).contains("12x"),
            "{engine}: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn numeric_words_reach_word_taking_builtins_as_text() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("2024", b"y\n")?;
    let output = command(&fixture)?
        .args([
            "--native",
            "-c",
            "cat 2024\nmkdir 2025\ntouch 2026\nls -1 2025\ngrep y 2024",
        ])
        .run()
        .expect("numeric words");
    assert_output(&output, 0, b"y\ny\n", b"");
    assert!(fixture.workspace().join("2025").is_dir());
    assert!(fixture.workspace().join("2026").is_file());
    fixture.close()
}

/// Without the `http` feature the binary has no HTTP or TLS stack: a URL is
/// refused with a diagnostic naming the feature, and nothing is fetched.
#[cfg(not(feature = "http"))]
#[test]
fn sourcing_a_url_without_http_support_names_the_missing_feature() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", "source https://example.invalid/setup.fsh"])
        .run()
        .expect("native source execution");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    assert!(
        stderr.contains("https://example.invalid/setup.fsh: sourcing a URL requires fsh built with the `http` feature"),
        "{stderr}"
    );
    fixture.close()
}

/// `type` describes the command the router would run: in auto mode that can be
/// an fsh builtin even though the `type` builtin itself is executed by the
/// POSIX frontend, and with `--posix` there is no router to consult.
#[test]
fn type_reports_the_command_the_router_would_run() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["-c", "type z doctor history echo"])
        .run()
        .expect("auto type");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        output.capture.stdout,
        b"z is a shell builtin\ndoctor is a shell builtin\nhistory is a shell builtin\necho is a shell builtin\n",
        "{output:?}"
    );

    let output = command(&fixture)?
        .args(["--posix", "-c", "type z"])
        .run()
        .expect("posix type");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(output.capture.stderr, b"type: z: not found\n", "{output:?}");

    // A utility the POSIX frontend owns stays a utility in both modes.
    let output = command(&fixture)?
        .args(["-c", "type ls"])
        .run()
        .expect("auto type of a utility");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let listing = String::from_utf8_lossy(&output.capture.stdout);
    assert!(listing.starts_with("ls is /"), "{listing}");
    assert!(listing.trim_end().ends_with("/ls"), "{listing}");

    // A `sh { … }` block chooses POSIX explicitly, so the island reports only
    // what it can run even though the surrounding invocation is in auto mode.
    let output = command(&fixture)?
        .args(["-c", "sh { type z; }"])
        .run()
        .expect("type inside a POSIX island");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stderr, b"type: z: not found\n", "{output:?}");

    let output = command(&fixture)?
        .args(["-c", "command -v z"])
        .run()
        .expect("auto command -v");
    assert_eq!(output.capture.stdout, b"z\n", "{output:?}");
    let output = command(&fixture)?
        .args(["--posix", "-c", "command -v z"])
        .run()
        .expect("posix command -v");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    fixture.close()
}

/// A record prints as an ordinary JSON object, not the tagged serde form that
/// only fsh itself can read.
#[test]
fn a_record_prints_as_plain_json() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--native", "-c", "let m = {a: 1, b: [2]}; echo $m"])
        .run()
        .expect("record display");
    assert_output(&output, 0, b"{\"a\":1,\"b\":[2]}\n", b"");
    let output = command(&fixture)?
        .args(["--native", "-c", "let m = {a: 1}; echo \"m={m}\""])
        .run()
        .expect("record interpolation");
    assert_output(&output, 0, b"m={\"a\":1}\n", b"");
    fixture.close()
}

/// `$HOSTNAME` names the machine as the environment reports it, in both
/// engines, and falls back to the system's own name, as `hostname` prints it.
#[test]
fn hostname_prefers_the_environment_and_falls_back_to_the_system_name() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for engine in ["--native", "--posix"] {
        let output = command(&fixture)?
            .env("HOSTNAME", "box.example")
            .args([engine, "-c", "echo $HOSTNAME"])
            .run()
            .expect("hostname from the environment");
        assert_output(&output, 0, b"box.example\n", b"");
    }
    let system = fixture
        .command("/bin/hostname")
        .run()
        .expect("the system hostname utility");
    assert_eq!(system.status.code(), Some(0), "{system:?}");
    for engine in ["--native", "--posix"] {
        let output = command(&fixture)?
            .env_remove("HOSTNAME")
            .args([engine, "-c", "echo $HOSTNAME"])
            .run()
            .expect("hostname from the system");
        assert_output(&output, 0, &system.capture.stdout, b"");
    }
    fixture.close()
}

/// `-h` and `--help` print the same help, which opens with the summary and
/// the usage line, and succeed without starting a shell.
#[test]
fn help_describes_the_command_line() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let long = command(&fixture)?.args(["--help"]).run().expect("--help");
    let short = command(&fixture)?.args(["-h"]).run().expect("-h");
    assert_eq!(long.status.code(), Some(0), "{long:?}");
    assert_eq!(long.capture.stderr, b"", "{long:?}");
    assert_eq!(short.capture.stdout, long.capture.stdout);
    let help = String::from_utf8_lossy(&long.capture.stdout);
    assert_eq!(
        help.lines().take(3).collect::<Vec<_>>(),
        [
            "fsh - A structured data shell with typed pipelines and capability-based security",
            "",
            "Usage: fsh [OPTION]... [SCRIPT] [ARG]...",
        ]
    );
    fixture.close()
}

#[test]
fn version_is_one_line_naming_the_shell() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let long = command(&fixture)?
        .args(["--version"])
        .run()
        .expect("--version");
    let short = command(&fixture)?.args(["-V"]).run().expect("-V");
    assert_eq!(long.status.code(), Some(0), "{long:?}");
    assert_eq!(short.capture.stdout, long.capture.stdout);
    let version = String::from_utf8_lossy(&long.capture.stdout);
    assert!(
        version.starts_with("fsh ") && version.ends_with('\n') && version.lines().count() == 1,
        "{version:?}"
    );
    fixture.close()
}

/// A command line fsh cannot read is a usage error: status 2, the problem,
/// a correction when one is close, and the usage line.
#[test]
fn a_malformed_command_line_is_a_usage_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let usage =
        "usage: fsh [OPTION]... [SCRIPT] [ARG]...\nTry `fsh --help` for more information.\n";
    for (arguments, problem) in [
        (
            &["--natve", "-c", "1"][..],
            "fsh: unknown option `--natve`\ndid you mean `--native`?\n",
        ),
        (
            &["--error-format", "fancy", "-c", "1"][..],
            "fsh: invalid value `fancy` for --error-format: expected one of `auto`, `human`, `compact`, `explain`, `json`, `posix`\n",
        ),
        (&["-c"][..], "fsh: option `-c` requires a value (COMMAND)\n"),
    ] {
        let output = fixture
            .command(shell_executable()?)
            .args(arguments)
            .run()
            .expect("malformed command line");
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert_eq!(output.capture.stdout, b"", "{arguments:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stderr),
            format!("{problem}{usage}"),
            "{arguments:?}"
        );
    }
    fixture.close()
}

/// Everything after SCRIPT is the script's, however much it looks like an
/// option of fsh's own; with `-c`, the first operand names the command.
#[test]
fn the_arguments_after_the_script_are_the_scripts() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("args.sh", b"echo \"$0|$*\"\n")?;
    let script = command(&fixture)?
        .args(["--posix", "args.sh", "--native", "-c", "x"])
        .run()
        .expect("script with option-like arguments");
    assert_output(&script, 0, b"args.sh|--native -c x\n", b"");
    let inline = command(&fixture)?
        .args(["--posix", "-c", "echo \"$0|$*\"", "name", "--strict", "-x"])
        .run()
        .expect("command with option-like arguments");
    assert_output(&inline, 0, b"name|--strict -x\n", b"");
    fixture.close()
}

#[test]
fn a_command_of_only_whitespace_does_nothing() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["--command", " \n\t "])
        .run()
        .expect("whitespace command");
    assert_output(&output, 0, b"", b"");
    fixture.close()
}

/// The binary decides what to be by the name it is run as: `fsh` or
/// `fshell` is the shell, `ls` the standalone utility, and any other name
/// is refused.
#[test]
fn the_name_it_runs_as_chooses_the_shell_or_a_utility() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let link = |name: &str| -> io::Result<std::path::PathBuf> {
        let path = fixture.root().join(name);
        std::os::unix::fs::symlink(shell_executable()?, &path)?;
        Ok(path)
    };
    let output = fixture
        .command(link("fshell")?)
        .args(["--no-color", "-c", "echo through-fshell"])
        .run()
        .expect("fshell name");
    assert_output(&output, 0, b"through-fshell\n", b"");

    fixture.create_directory("listing/subdirectory")?;
    let output = fixture
        .command(link("ls")?)
        .args(["--color=always", "listing"])
        .run()
        .expect("ls name");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    assert!(
        stdout.contains("subdirectory") && stdout.contains("\x1b["),
        "{stdout:?}"
    );

    let output = fixture
        .command(link("frobnicate")?)
        .run()
        .expect("unknown name");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.capture.stderr)
            .contains("not available as a standalone utility"),
        "{output:?}"
    );
    fixture.close()
}

/// `FSH_TRACE_FILE` records each start-up phase as a JSON line with how it
/// finished.
#[test]
fn a_trace_records_the_start_up_phases_with_their_outcomes() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let trace = fixture.root().join("trace.jsonl");
    let output = command(&fixture)?
        .env("FSH_TRACE_FILE", &trace)
        .args(["-c", "echo traced"])
        .run()
        .expect("traced command");
    assert_output(&output, 0, b"traced\n", b"");
    let records: Vec<serde_json::Value> = std::fs::read_to_string(&trace)?
        .lines()
        .map(|line| serde_json::from_str(line).map_err(io::Error::other))
        .collect::<io::Result<_>>()?;
    for name in ["cli.parse", "startup.core_init"] {
        let record = records
            .iter()
            .find(|record| record["name"] == name)
            .unwrap_or_else(|| unreachable!("no `{name}` span in {records:?}"));
        assert_eq!(record["outcome"], "ok", "{name}");
    }
    fixture.close()
}

/// `sleep` waits for the duration it is given, in any unit it accepts.
#[test]
fn sleep_waits_for_its_duration() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let started = std::time::Instant::now();
    let output = command(&fixture)?
        .args(["--native", "-c", "sleep 150ms; echo done"])
        .run()
        .expect("sleep");
    assert!(started.elapsed() >= std::time::Duration::from_millis(150));
    assert_output(&output, 0, b"done\n", b"");
    fixture.close()
}

/// What the shell's environment table, not the process it started in, says a
/// command inherits: a variable the shell unsets is gone from every child,
/// whichever engine ran the script and wherever the variable came from.
fn run_with_inherited_foo(engine: &str, script: &str) -> io::Result<ProcessOutput> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .env("FOO", "hello")
        .args([engine, "-c", script])
        .run()
        .expect("inherited environment execution");
    fixture.close()?;
    Ok(output)
}

#[test]
fn an_inherited_variable_reaches_external_and_builtin_commands() -> io::Result<()> {
    for engine in ["--native", "--posix"] {
        let output = run_with_inherited_foo(engine, "/usr/bin/printenv FOO; printenv FOO")?;
        assert_output(&output, 0, b"hello\nhello\n", b"");
    }
    Ok(())
}

#[test]
fn unset_removes_an_inherited_variable_from_an_external_child() -> io::Result<()> {
    for engine in ["--native", "--posix"] {
        let output = run_with_inherited_foo(engine, "unset FOO; /usr/bin/printenv FOO; echo $?")?;
        assert_output(&output, 0, b"1\n", b"");
    }
    Ok(())
}

#[test]
fn unset_removes_an_inherited_variable_from_the_printenv_builtin() -> io::Result<()> {
    for engine in ["--native", "--posix"] {
        let output = run_with_inherited_foo(engine, "unset FOO; printenv FOO; echo $?")?;
        assert_output(&output, 0, b"1\n", b"");
    }
    Ok(())
}

#[test]
fn an_inherited_variable_unset_stays_unset_after_a_later_command_reads_the_environment()
-> io::Result<()> {
    let output = run_with_inherited_foo(
        "--native",
        "unset FOO; export BAR=1; /usr/bin/env > /dev/null; /usr/bin/printenv FOO; echo $?",
    )?;
    assert_output(&output, 0, b"1\n", b"");
    Ok(())
}
