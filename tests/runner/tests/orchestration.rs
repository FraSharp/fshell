//! Real runner control flow against explicit, bounded tool stand-ins.
//! No nested builds, inherited tool lookup or parent environment changes.

use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use serde_json::Value;
use std::io;
use std::path::Path;

fn fixture(mode: &str) -> io::Result<ShellFixture> {
    use std::os::unix::fs::PermissionsExt;
    let fixture = ShellFixture::new()?;
    fixture.create_file("mode", mode.as_bytes())?;
    let instruments = fshell_test_runner::INSTRUMENTS
        .iter()
        .map(|(name, _)| *name);
    for name in std::iter::once("fsh").chain(instruments) {
        fixture.create_file(format!("fake-{name}"), b"not executed")?;
    }
    // Reference shells the runner resolves on PATH. Only bash is executed,
    // for its version probe, and the stand-in answers it without a real bash.
    let version: &[u8] = if mode == "bash-old" { b"5.2" } else { b"5.3" };
    let mut shells = vec![("bash", [b"#!/bin/sh\nprintf ", version, b"\n"].concat())];
    if mode != "dash-missing" {
        shells.push(("dash", b"#!/bin/sh\nexit 99\n".to_vec()));
    }
    // Reference utilities are resolved but never executed.
    shells.push(("du", b"#!/bin/sh\nexit 99\n".to_vec()));
    shells.push(("git", b"#!/bin/sh\nexit 99\n".to_vec()));
    if mode != "ls-shim" {
        shells.push(("ls", b"#!/bin/sh\nexit 99\n".to_vec()));
    }
    for (name, script) in shells {
        let path = fixture.create_file(Path::new("tools").join(name), &script)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    if mode == "ls-shim" {
        let shell = fixture.create_file(Path::new("installed").join("fsh"), b"not executed")?;
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o700))?;
        std::os::unix::fs::symlink(shell, fixture.workspace().join("tools").join("ls"))?;
    }
    Ok(fixture)
}

fn runner(fixture: &ShellFixture, args: &[&str]) -> ProcessOutput {
    let mut command = ProcessCommand::new(
        env!("CARGO_BIN_EXE_fshell-test-runner"),
        fixture.workspace(),
    )
    .env("CARGO", env!("CARGO_BIN_EXE_fshell-orchestration-probe"))
    .env("RUSTC", env!("CARGO_BIN_EXE_fshell-orchestration-probe"))
    .env("FSHELL_ORCHESTRATION_PROBE_ROOT", fixture.workspace())
    .env("PATH", fixture.workspace().join("tools"))
    // Ambient target selection the runner must not let reach Cargo.
    .env("CARGO_BUILD_TARGET", "x86_64-unknown-linux-gnu");
    // Stale caller artifacts the runner must never forward.
    for variable in fshell_test_runner::artifact_variables() {
        command = command.env(variable, format!("/stale/caller/{variable}"));
    }
    command.args(args).run().expect("bounded runner invocation")
}

fn calls(fixture: &ShellFixture) -> io::Result<Vec<Value>> {
    fixture
        .read_file("calls")?
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).map_err(io::Error::other))
        .collect()
}

fn operation(call: &Value) -> String {
    let args = call["args"].as_array().expect("argument array");
    let first = args[0].as_str().expect("tool operation");
    match args.get(1).and_then(Value::as_str) {
        Some(second) if first == "nextest" => format!("nextest {second}"),
        _ => first.to_string(),
    }
}

fn operations(calls: &[Value]) -> Vec<String> {
    calls.iter().map(operation).collect()
}

fn has_pair(call: &Value, option: &str, value: &str) -> bool {
    call["args"]
        .as_array()
        .expect("argument array")
        .windows(2)
        .any(|pair| pair[0] == option && pair[1] == value)
}

fn has_flag(call: &Value, flag: &str) -> bool {
    call["args"]
        .as_array()
        .expect("argument array")
        .iter()
        .any(|argument| argument == flag)
}

fn filter_expression(call: &Value) -> &str {
    call["args"]
        .as_array()
        .expect("argument array")
        .windows(2)
        .find(|pair| pair[0] == "--filter-expr")
        .map(|pair| pair[1].as_str().expect("filter value"))
        .expect("filter expression")
}

#[test]
fn library_selection_never_builds_or_passes_a_shell_executable() -> io::Result<()> {
    let fixture = fixture("success")?;
    let output = runner(&fixture, &["--suite", "library", "--release"]);
    assert!(output.status.success(), "{output:?}");
    let calls = calls(&fixture)?;
    assert_eq!(
        operations(&calls),
        [
            "nextest --version",
            "-vV",
            "metadata",
            "nextest list",
            "nextest run"
        ]
    );
    let listing = &calls[3];
    assert!(has_pair(listing, "--message-format", "json"));
    assert!(!has_flag(listing, "--features"));
    assert!(!has_flag(listing, "--filter-expr"));
    assert!(!has_flag(listing, "--profile"));
    let run = calls.last().expect("nextest run");
    assert_eq!(run["artifacts"], serde_json::json!({}));
    assert!(has_pair(run, "--profile", "library"));
    assert!(!has_flag(run, "--features"));
    assert!(has_pair(run, "--test", "library"));
    assert!(!has_pair(run, "--test", "executable"));
    assert!(
        run["args"]
            .as_array()
            .expect("args")
            .contains(&Value::from("--release"))
    );
    let filter = filter_expression(run);
    assert!(filter.contains("package(=fshell-posix)"), "{filter}");
    assert!(
        filter.contains("test(eval::capture_transport::)"),
        "{filter}"
    );
    assert!(
        filter.contains("package(=fshell-specifications)"),
        "{filter}"
    );
    fixture.close()
}

#[test]
fn executable_selection_uses_only_the_selected_cargo_artifact_and_host_layout() -> io::Result<()> {
    let fixture = fixture("success")?;
    let output = runner(&fixture, &["--suite", "executable", "--release"]);
    assert!(output.status.success(), "{output:?}");
    let calls = calls(&fixture)?;
    assert_eq!(
        operations(&calls),
        [
            "nextest --version",
            "-vV",
            "metadata",
            "build",
            "build",
            "nextest run"
        ]
    );
    let build = &calls[3];
    let instruments = &calls[4];
    let run = &calls[5];
    assert!(has_pair(instruments, "--package", "fshell-test-support"));
    assert!(!has_flag(instruments, "--features"));
    for call in [build, instruments, run] {
        // No explicit target: Cargo's host layout, shared with `cargo test`.
        assert!(!has_flag(call, "--target"));
        assert_eq!(call["build_target"], Value::Null);
        assert!(
            call["args"]
                .as_array()
                .expect("args")
                .contains(&Value::from("--locked"))
        );
        assert!(
            call["args"]
                .as_array()
                .expect("args")
                .contains(&Value::from("--release"))
        );
    }
    assert!(!has_flag(build, "--features"));
    assert!(!has_flag(run, "--features"));
    assert!(has_pair(run, "--profile", "executable"));
    assert!(has_pair(run, "--test", "executable"));
    assert!(!has_pair(run, "--test", "library"));
    let path = |relative: &Path| {
        Value::from(
            fixture
                .workspace()
                .join(relative)
                .to_str()
                .expect("fixture path"),
        )
    };
    let mut expected = serde_json::Map::new();
    expected.insert(
        fshell_test_runner::EXECUTABLE_VARIABLE.into(),
        path(Path::new("fake-fsh")),
    );
    for (name, variable) in fshell_test_runner::INSTRUMENTS {
        expected.insert((*variable).into(), path(Path::new(&format!("fake-{name}"))));
    }
    for (name, variable) in fshell_test_runner::REFERENCE_SHELLS
        .iter()
        .chain(fshell_test_runner::REFERENCE_UTILITIES)
    {
        expected.insert((*variable).into(), path(&Path::new("tools").join(name)));
    }
    assert_eq!(run["artifacts"], Value::Object(expected));
    fixture.close()
}

#[test]
fn support_selection_neither_queries_specifications_nor_builds_the_shell() -> io::Result<()> {
    let fixture = fixture("success")?;
    let output = runner(&fixture, &["--suite", "support"]);
    assert!(output.status.success(), "{output:?}");
    let calls = calls(&fixture)?;
    assert_eq!(
        operations(&calls),
        ["nextest --version", "-vV", "nextest run"]
    );
    let run = calls.last().expect("nextest run");
    assert_eq!(run["artifacts"], serde_json::json!({}));
    assert!(has_pair(run, "--profile", "support"));
    fixture.close()
}

#[cfg(target_os = "linux")]
#[test]
fn containment_selection_has_no_shell_artifact_or_specification_metadata_dependency()
-> io::Result<()> {
    let fixture = fixture("success")?;
    let output = runner(&fixture, &["--suite", "containment"]);
    assert!(output.status.success(), "{output:?}");
    let calls = calls(&fixture)?;
    assert_eq!(
        operations(&calls),
        ["nextest --version", "-vV", "nextest run"]
    );
    let run = calls.last().expect("nextest run");
    assert_eq!(run["artifacts"], serde_json::json!({}));
    assert!(has_pair(run, "--profile", "containment"));
    assert!(has_pair(run, "--test", "namespace_containment"));
    fixture.close()
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_containment_hosts_fail_before_any_tool_invocation() -> io::Result<()> {
    let fixture = fixture("success")?;
    let output = runner(&fixture, &["--suite", "containment"]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        fixture
            .read_file("calls")
            .expect_err("no tools should execute")
            .kind(),
        io::ErrorKind::NotFound
    );
    fixture.close()
}

#[test]
fn unclassified_missing_or_ambiguous_specification_targets_fail_before_building() -> io::Result<()>
{
    for mode in [
        "metadata-unknown",
        "metadata-missing",
        "metadata-ambiguous",
        "metadata-fail",
    ] {
        let fixture = fixture(mode)?;
        let output = runner(&fixture, &["--suite", "executable"]);
        assert!(!output.status.success(), "{mode}: {output:?}");
        let calls = calls(&fixture)?;
        assert_eq!(
            operations(&calls),
            ["nextest --version", "-vV", "metadata"],
            "{mode}"
        );
        fixture.close()?;
    }
    Ok(())
}

#[test]
fn failed_builds_and_absent_artifacts_never_start_nextest_execution() -> io::Result<()> {
    for (mode, builds) in [
        ("build-fail", 1),
        ("artifact-missing", 1),
        ("instrument-missing", 2),
    ] {
        let fixture = fixture(mode)?;
        let output = runner(&fixture, &["--suite", "executable"]);
        assert!(!output.status.success(), "{mode}: {output:?}");
        let calls = calls(&fixture)?;
        let mut expected = vec!["nextest --version", "-vV", "metadata"];
        expected.extend(std::iter::repeat_n("build", builds));
        assert_eq!(operations(&calls), expected, "{mode}");
        fixture.close()?;
    }
    Ok(())
}

#[test]
fn listing_guard_fails_before_build_or_execution_when_a_family_disappears() -> io::Result<()> {
    let fixture = fixture("listing-gap")?;
    let output = runner(&fixture, &["--suite", "library"]);
    assert!(!output.status.success(), "{output:?}");
    let calls = calls(&fixture)?;
    assert_eq!(
        operations(&calls),
        ["nextest --version", "-vV", "metadata", "nextest list"]
    );
    let stderr = std::str::from_utf8(&output.capture.stderr).expect("runner stderr");
    assert!(stderr.contains("lost curated families"), "{stderr}");
    // The probe drops the first family of this package, whatever it is now
    // called: a hardcoded name here goes stale every time a suite moves.
    let dropped = fshell_test_runner::guarded_library_families()
        .iter()
        .find(|(package, _)| *package == "fshell-posix")
        .map(|(_, families)| families[0])
        .expect("a curated posix family");
    assert!(stderr.contains(dropped), "{stderr}");
    assert!(!operations(&calls).contains(&"nextest run".to_string()));
    fixture.close()
}

#[test]
fn failed_prerequisites_and_nextest_verdicts_propagate_to_the_runner_exit() -> io::Result<()> {
    for (mode, expected) in [
        ("version-fail", vec!["nextest --version"]),
        ("rustc-fail", vec!["nextest --version", "-vV"]),
        (
            "nextest-fail",
            vec![
                "nextest --version",
                "-vV",
                "metadata",
                "nextest list",
                "nextest run",
            ],
        ),
    ] {
        let fixture = fixture(mode)?;
        let output = runner(&fixture, &["--suite", "library"]);
        assert!(!output.status.success(), "{mode}: {output:?}");
        assert_eq!(operations(&calls(&fixture)?), expected, "{mode}");
        fixture.close()?;
    }
    Ok(())
}

#[test]
fn an_explicit_native_target_is_forwarded_to_build_and_run() -> io::Result<()> {
    let fixture = fixture("success")?;
    let output = runner(
        &fixture,
        &[
            "--suite",
            "executable",
            "--target",
            "aarch64-unknown-linux-gnu",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let calls = calls(&fixture)?;
    for call in &calls[3..] {
        assert!(has_pair(call, "--target", "aarch64-unknown-linux-gnu"));
        assert_eq!(call["build_target"], Value::Null);
    }
    fixture.close()
}

#[test]
fn missing_or_outdated_reference_shells_fail_before_any_build() -> io::Result<()> {
    for (mode, reason) in [
        ("dash-missing", "dash is required"),
        ("bash-old", "reference bash 5.2 is too old"),
    ] {
        let fixture = fixture(mode)?;
        let output = runner(&fixture, &["--suite", "executable"]);
        assert!(!output.status.success(), "{mode}: {output:?}");
        let stderr = std::str::from_utf8(&output.capture.stderr).expect("runner stderr");
        assert!(stderr.contains(reason), "{mode}: {stderr}");
        assert_eq!(
            operations(&calls(&fixture)?),
            ["nextest --version", "-vV", "metadata"],
            "{mode}"
        );
        fixture.close()?;
    }
    Ok(())
}

#[test]
fn a_reference_utility_that_is_a_shell_shim_fails_before_any_build() -> io::Result<()> {
    let fixture = fixture("ls-shim")?;
    let output = runner(&fixture, &["--suite", "executable"]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = std::str::from_utf8(&output.capture.stderr).expect("runner stderr");
    assert!(
        stderr.contains("reference ls") && stderr.contains("is a shim of the fsh shell"),
        "{stderr}"
    );
    assert_eq!(
        operations(&calls(&fixture)?),
        ["nextest --version", "-vV", "metadata"]
    );
    fixture.close()
}
