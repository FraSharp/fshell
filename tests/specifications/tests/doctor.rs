//! `doctor` reports the shell's own health: one record per check, a status,
//! and an exit status that a script can branch on.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::{ProcessCommand, ProcessOutput};
use serde_json::Value;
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

fn records(output: &ProcessOutput) -> Vec<Value> {
    stdout(output)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).expect("a piped doctor emits one JSON record per check")
        })
        .collect()
}

fn check<'a>(records: &'a [Value], name: &str) -> &'a Value {
    records
        .iter()
        .find(|record| record["check"] == name)
        .expect("the check is reported")
}

#[test]
fn a_healthy_shell_reports_every_check_and_exits_successfully() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "doctor")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report = stdout(&output);
    for check in [
        "binary",
        "config",
        "history",
        "frecency",
        "path",
        "login-shell",
        "terminal",
        "environment",
        "capabilities",
        "sandbox",
    ] {
        assert!(
            report.lines().any(|line| line.contains(check)),
            "missing {check} in {report}"
        );
    }
    assert!(report.contains("checks:"), "{report}");
    assert!(stderr(&output).is_empty(), "{}", stderr(&output));
    fixture.close()
}

#[test]
fn records_carry_a_status_and_a_detail_per_check() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "doctor | limit 100")?;
    let records = records(&output);
    assert!(!records.is_empty());
    for record in &records {
        let status = record["status"].as_str().expect("a status");
        assert!(["ok", "warn", "fail", "skip"].contains(&status), "{record}");
        assert!(
            record["detail"]
                .as_str()
                .is_some_and(|detail| !detail.is_empty()),
            "{record}"
        );
        assert!(record["hint"].is_string(), "{record}");
    }
    assert_eq!(
        check(&records, "binary")["status"],
        "ok",
        "the running binary is healthy"
    );
    fixture.close()
}

#[test]
fn a_configuration_script_that_does_not_parse_fails_the_check() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // The fixture's config directory is outside its workspace.
    std::fs::write(fixture.config().join("init.fsh"), b"let = \n")?;
    let output = run(&fixture, "doctor | filter check == \"config\"")?;
    let records = records(&output);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["status"], "fail");
    let detail = records[0]["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("does not parse"), "{detail}");
    assert!(
        records[0]["hint"]
            .as_str()
            .is_some_and(|hint| hint == "Fix the reported line in init.fsh"),
        "{records:?}"
    );
    fixture.close()
}

#[test]
fn a_settings_file_that_does_not_parse_fails_the_check() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let settings = fixture.config().join("settings.toml");
    std::fs::write(&settings, b"[options\n")?;
    let output = run(&fixture, "doctor | filter check == \"config\"")?;
    let records = records(&output);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["status"], "fail");
    let detail = records[0]["detail"].as_str().unwrap_or_default();
    assert!(
        detail.starts_with(&format!("{} does not parse: ", settings.display())),
        "{detail}"
    );
    assert_eq!(
        records[0]["hint"],
        "Fix the reported line, or remove the file to start from the defaults"
    );
    assert_eq!(std::fs::read(&settings)?, b"[options\n");
    fixture.close()
}

#[test]
fn a_saved_entry_startup_would_skip_is_a_warning() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let settings = fixture.config().join("settings.toml");
    std::fs::write(&settings, b"[options]\nfrobnicate = 1\n")?;
    let output = run(&fixture, "doctor | filter check == \"config\"")?;
    let records = records(&output);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["status"], "warn");
    assert_eq!(
        records[0]["detail"],
        format!("{}: options.frobnicate: unknown option", settings.display())
    );
    assert_eq!(
        records[0]["hint"],
        "Startup skips this entry; fix or remove it"
    );
    fixture.close()
}

#[test]
fn a_failing_check_makes_the_command_exit_1_without_a_second_message() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // The fixture's config directory is outside its workspace.
    std::fs::write(fixture.config().join("init.fsh"), b"let = \n")?;
    let output = run(&fixture, "doctor")?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        stdout(&output).contains("fail  config"),
        "{}",
        stdout(&output)
    );
    assert!(
        stderr(&output).is_empty(),
        "the report is the message: {}",
        stderr(&output)
    );
    fixture.close()
}

#[test]
fn a_corrupt_frecency_database_is_named_not_rewritten() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let visits = fixture.state().join("frecency.json");
    std::fs::write(&visits, b"not a visit database")?;
    let output = command(&fixture)?
        .env("FSH_Z_DB_PATH", &visits)
        .args(["--native", "-c", "doctor | filter check == \"frecency\""])
        .run()
        .map_err(io::Error::other)?;
    let records = records(&output);
    assert_eq!(records[0]["status"], "fail", "{records:?}");
    assert!(
        records[0]["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("Delete it")),
        "{records:?}"
    );
    assert_eq!(
        std::fs::read(&visits)?,
        b"not a visit database",
        "the check must not repair what it reports"
    );
    fixture.close()
}

#[test]
fn quiet_mode_keeps_only_the_checks_that_need_attention() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    // The fixture's config directory is outside its workspace.
    std::fs::write(fixture.config().join("init.fsh"), b"let = \n")?;
    let output = run(&fixture, "doctor -q")?;
    let report = stdout(&output);
    assert!(report.contains("config"), "{report}");
    assert!(
        !report.contains("ok    binary"),
        "healthy checks are hidden: {report}"
    );
    fixture.close()
}

#[test]
fn an_unknown_argument_is_a_usage_error() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "doctor --fix")?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        stderr(&output).contains("doctor: unknown option `--fix`"),
        "{}",
        stderr(&output)
    );
    fixture.close()
}

#[test]
fn help_documents_the_command() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, "doctor --help")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let help = stdout(&output);
    assert!(help.contains("doctor"), "{help}");
    assert!(help.contains("check"), "{help}");
    fixture.close()
}
