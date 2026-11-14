//! The commands that inspect and adjust the running shell: `history` queries
//! the ledger every invocation writes, `profile` measures it, `theme` and
//! `prompt` change how it looks, and `session` names what it saves.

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

fn assert_prints(fixture: &ShellFixture, script: &str, stdout: &str) -> io::Result<()> {
    let output = run(fixture, script)?;
    assert_eq!(output.status.code(), Some(0), "{script}: {output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        stdout,
        "{script}"
    );
    assert_eq!(output.capture.stderr, b"", "{script}");
    Ok(())
}

#[test]
fn history_answers_from_the_ledger_every_invocation_writes() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for status in ["3", "4", "3"] {
        let output = run(&fixture, &format!("exit {status}"))?;
        assert_eq!(output.status.code(), status.parse().ok(), "{output:?}");
    }
    // The query is in the ledger too, recorded before it runs, so the text
    // `exit 4` matches the earlier command and this one.
    assert_prints(
        &fixture,
        "history --exit 3 | count; history --exit 4 --limit 1 | count; history 'exit 4' | count",
        "2\n1\n2\n",
    )?;
    fixture.close()
}

#[test]
fn profile_switches_measurement_on_and_off() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_prints(
        &fixture,
        "profile on; profile off; profile reset",
        "Profiling enabled.\nProfiling disabled.\nProfiling data reset.\n",
    )?;
    fixture.close()
}

#[test]
fn theme_names_the_active_theme_and_lists_one_record_per_theme() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let themes = fixture.config().join("themes");
    std::fs::create_dir_all(&themes)?;
    std::fs::write(themes.join("mine.toml"), "")?;
    assert_prints(
        &fixture,
        "theme; theme show; theme current",
        "Active theme: default\ndefault\ndefault\n",
    )?;

    let output = run(&fixture, "theme list")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let listed = String::from_utf8_lossy(&output.capture.stdout).into_owned();
    let names: Vec<&str> = listed.lines().collect();
    assert!(
        names.contains(&"default") && names.contains(&"mine"),
        "{listed}"
    );
    assert!(names.is_sorted(), "{listed}");
    assert_prints(&fixture, "theme ls", &listed)?;
    assert_prints(
        &fixture,
        "theme list | count",
        &format!("{}\n", names.len()),
    )?;
    fixture.close()
}

#[test]
fn prompt_adds_and_removes_segments_on_either_side() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_prints(
        &fixture,
        "prompt reset; prompt add time r; prompt remove time right; prompt add time",
        "Prompt config reset to defaults\nAdded time to right side\n\
         Removed Time from right side\nAdded time to left side\n",
    )?;
    fixture.close()
}

#[test]
fn session_save_names_this_session() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_prints(
        &fixture,
        "session save work; echo $FSH_SESSION_NAME",
        "work\n",
    )?;
    fixture.close()
}
