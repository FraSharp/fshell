//! The commands that inspect and adjust the running shell: `history` queries
//! the ledger every invocation writes, `profile` measures it, `theme` and
//! `prompt` change how it looks, `session` names what it saves, and
//! `reload --full` restarts it unless a job the shell still owns would be
//! left behind.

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
fn prompt_reload_names_a_file_it_cannot_parse_and_keeps_the_layout() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let layout = fixture.config().join("prompt.toml");
    std::fs::write(&layout, "[[left]]\ntype = \"time\"\n")?;
    let script = format!(
        "prompt reload\nprompt add date right\necho before\nprompt show\n\
         printf '[[left]\\n' > '{}'\nprompt reload\necho \"rc=$?\"\nprompt show",
        layout.display()
    );
    let output = run(&fixture, &script)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    let report = format!("error[FSH-CFG-001]: {}: TOML parse error", layout.display());
    assert!(stderr.contains(&report), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.capture.stdout);
    let unmarked = |what: &str| io::Error::other(format!("no {what} marker: {stdout}"));
    let (_, rest) = stdout
        .split_once("before\n")
        .ok_or_else(|| unmarked("before"))?;
    let (before, after) = rest
        .split_once("\nrc=2\n")
        .ok_or_else(|| unmarked("rc=2"))?;
    assert_eq!(before.trim_end(), after.trim_end(), "{stdout}");
    assert!(
        before.contains("1. Time") && before.contains("1. Date"),
        "{stdout}"
    );
    assert_eq!(std::fs::read(&layout)?, b"[[left]\n");
    fixture.close()
}

#[test]
fn funced_opens_visual_before_editor() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let fixture = ShellFixture::new()?;
    // Each stub rewrites the file `funced` hands it with a body of its own, so
    // the greeting `greet` prints names the editor that ran.
    let mut stubs = Vec::new();
    for name in ["visual", "editor"] {
        let stub = fixture.create_file(
            format!("{name}.sh"),
            format!("#!/bin/sh\nprintf 'fn greet() {{ echo {name} }}\\n' > \"$1\"\n").as_bytes(),
        )?;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))?;
        stubs.push(stub.display().to_string());
    }
    let output = run(
        &fixture,
        &format!(
            "fn greet() {{ echo old }}\nexport VISUAL='{}'\nexport EDITOR='{}'\nfunced greet\ngreet",
            stubs[0], stubs[1]
        ),
    )?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        "function 'greet' updated in memory.\nvisual\n"
    );
    assert_eq!(output.capture.stderr, b"", "{output:?}");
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

/// Replacing the process image would orphan a job the shell still owns, so
/// `reload --full` refuses, names the job and asks nothing; the job is left
/// for the script to end.
#[test]
fn reload_full_refuses_while_a_job_is_running() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        "sleep 30 >/dev/null 2>&1 & reload --full; let rc = $?; kill %1; wait; exit $rc",
    )?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        "<command-line>:1:28: error[FSH-GEN-001]: reload: 1 job is still running: \
         [1] sleep 30 > /dev/null 2>&1\n  \
         help: wait for it, end it with `kill %1`, or `disown` it to keep it \
         running across the restart\n",
        "{output:?}"
    );
    fixture.close()
}

/// A disowned job is no longer the shell's to leave behind, so the restart
/// goes ahead and keeps it running across the new image.
#[test]
fn reload_full_restarts_past_a_disowned_job() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    std::fs::write(
        fixture.config().join("settings.toml"),
        "[options]\nwelcome = false\nclear_on_reload = \"never\"\n",
    )?;
    let output = run(&fixture, "sleep 3 >/dev/null 2>&1 & disown; reload --full")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stderr, b"", "{output:?}");
    assert_eq!(
        output.capture.stdout, b"  \x1b[36m->\x1b[0m  restarting...\n",
        "{output:?}"
    );
    fixture.close()
}
