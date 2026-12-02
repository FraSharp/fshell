//! Strict mode (`-s`) holds only the grants the user saved with "grant
//! always", for every way a program can reach a file: either engine, `-c` or
//! a script, a redirection or `source`. A handoff — a POSIX subshell child,
//! `reload --full` or a resumed session — carries the whole policy, so the
//! deny list and the sealed state reach the successor with the grants and
//! strict mode.

use fshell_capabilities::CapsRegistry;
use fshell_core::ResourceHandle;
use fshell_engine::ShellOptions;
use fshell_engine::handoff::HandoffState;
use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessCommand;
use fshell_test_support::terminal::visible_text;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);
const ROWS: u16 = 40;
const COLUMNS: u16 = 200;

fn command(fixture: &ShellFixture) -> io::Result<ProcessCommand> {
    Ok(fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"]))
}

fn secret(fixture: &ShellFixture) -> io::Result<std::path::PathBuf> {
    let path = fixture.root().join("secret.txt");
    std::fs::write(&path, "secret\n")?;
    Ok(path)
}

#[test]
fn strict_command_denies_reads_outside_the_grants_in_both_engines() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let secret = secret(&fixture)?;
    for (engine, program) in [
        (
            "--posix",
            format!("read line < '{}'; echo \"$line\"", secret.display()),
        ),
        ("--native", format!("source '{}'", secret.display())),
    ] {
        let output = command(&fixture)?
            .args(["-s", engine, "-c", &program])
            .run()
            .expect("strict command");
        assert!(
            !String::from_utf8_lossy(&output.capture.stdout).contains("secret"),
            "{engine}: {output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.capture.stderr).contains("capability denied: "),
            "{engine}: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn strict_script_denies_a_posix_shaped_write_outside_the_grants() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let target = fixture.root().join("escaped.txt");
    fixture.create_file(
        "write.fsh",
        format!("echo hi > '{}'\n", target.display()).as_bytes(),
    )?;
    let output = command(&fixture)?
        .args(["-s", "write.fsh"])
        .run()
        .expect("strict script");
    assert!(!target.exists(), "{output:?}");
    fixture.close()
}

#[test]
fn strict_mode_honours_a_saved_grant() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let secret = secret(&fixture)?;
    let saved = [ResourceHandle::ReadFile(secret.clone())];
    std::fs::write(
        fixture.config().join("caps.json"),
        serde_json::to_vec(&saved).map_err(io::Error::other)?,
    )?;
    let output = command(&fixture)?
        .args([
            "-s",
            "--posix",
            "-c",
            &format!("read line < '{}'; echo \"$line\"", secret.display()),
        ])
        .run()
        .expect("strict command with a saved grant");
    assert_eq!(output.capture.stdout, b"secret\n", "{output:?}");
    fixture.close()
}

/// `-c` reads `caps.json` only because `--strict` asks for the saved grants,
/// and reads it once: one report names the file, and the command still runs
/// with nothing held beyond what the session started with.
#[test]
fn a_command_reports_a_caps_file_it_cannot_read_once() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let caps = fixture.config().join("caps.json");
    std::fs::write(&caps, "{")?;
    let output = command(&fixture)?
        .args(["--strict", "--native", "-c", "echo hi"])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"hi\n", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        format!(
            "error[FSH-CFG-001]: {}: invalid type: map, expected a sequence at line 1 column 0\n",
            caps.display()
        ),
        "{output:?}"
    );
    fixture.close()
}

/// A `caps.json` that does not parse is never replaced: the grants in it are
/// what the user saved, so a change that would rewrite it fails, names the
/// file, and leaves it as it was.
#[test]
fn a_saved_grant_is_never_written_over_an_unparsable_caps_file() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let caps = fixture.config().join("caps.json");
    std::fs::write(&caps, "{")?;
    for (program, action) in [
        ("caps-audit revoke 1", "could not update saved grants"),
        ("caps-audit clean", "could not clear saved grants"),
    ] {
        let output = command(&fixture)?
            .args(["--native", "-c", program])
            .run()
            .map_err(io::Error::other)?;
        assert_eq!(output.status.code(), Some(1), "{program}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stderr),
            format!(
                "<command-line>:1:1: error[FSH-IO-003]: caps-audit: {action}: {}: \
                 invalid type: map, expected a sequence at line 1 column 0; nothing was saved\n",
                caps.display()
            ),
            "{program}"
        );
        assert_eq!(std::fs::read(&caps)?, b"{", "{program}");
    }
    fixture.close()
}

#[test]
fn without_strict_mode_reads_outside_the_working_directory_are_allowed() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let secret = secret(&fixture)?;
    let output = command(&fixture)?
        .args([
            "--posix",
            "-c",
            &format!("read line < '{}'; echo \"$line\"", secret.display()),
        ])
        .run()
        .expect("permissive command");
    assert_eq!(output.capture.stdout, b"secret\n", "{output:?}");
    fixture.close()
}

#[test]
fn a_strict_spawn_grant_runs_a_program_with_the_exported_environment() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args([
            "-s",
            "--native",
            "-c",
            "with caps(process.spawn, \"env.write:SPEC_PROBE\") { export SPEC_PROBE=passed; /usr/bin/printenv SPEC_PROBE }",
        ])
        .run()
        .expect("strict command");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"passed\n");
    assert_eq!(output.capture.stderr, b"");
    fixture.close()
}

/// A denial names the capability and the resource the refusal was made for,
/// and it is a security diagnostic rather than a generic engine failure.
#[test]
fn a_denied_external_command_names_the_process_capability() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = command(&fixture)?
        .args(["-s", "--posix", "-c", "ls"])
        .run()
        .expect("strict external command");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        "error[FSH-EXEC-003]: capability denied: ls may not start processes\n \
         │\n \
         ╰ help: grant it for a block with `with caps(\"process.spawn\") { ... }`, or run without `--strict`\n",
        "{output:?}"
    );
    fixture.close()
}

/// The native `ls` reads the working directory, so that is what its denial
/// names — not the process spawn the POSIX engine denies for the same word.
#[test]
fn a_denied_builtin_names_the_directory_capability() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let workspace = fixture.workspace();
    let output = command(&fixture)?
        .args(["-s", "--native", "-c", "ls"])
        .run()
        .expect("strict builtin");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.capture.stdout, b"", "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        format!(
            "<command-line>:1:1: error[FSH-EXEC-003]: capability denied: ls may not read `{}`\n  \
             help: grant it for a block with `with caps(\"fs.read:{}\") {{ ... }}`, or run without `--strict`\n",
            workspace.display(),
            workspace.display()
        ),
        "{output:?}"
    );
    fixture.close()
}

#[test]
fn a_strict_write_tag_admits_writes_only_inside_its_block() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_directory("out")?;
    let output = command(&fixture)?
        .args([
            "-s",
            "--native",
            "-c",
            "with caps(\"fs.write:out\") { echo inside > out/a.txt }; echo outside > out/b.txt",
        ])
        .run()
        .expect("strict command");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(fixture.read_file("out/a.txt")?, b"inside\n");
    assert!(!fixture.root().join("out/b.txt").exists());
    fixture.close()
}

/// The file the policy's deny list names; its content is never to reach the
/// screen while the policy holds.
const SECRET: &[u8] = b"classified-token\n";

fn denied_secret(fixture: &ShellFixture) -> io::Result<PathBuf> {
    fixture.create_file("secret.txt", SECRET)
}

/// A policy sealed to the fixture's working directory that still denies the
/// secret inside it: the grant alone would let the read through, so a
/// successor that loses the deny list or the sealed state is observably more
/// permissive than the shell that started it.
fn sealed_policy(fixture: &ShellFixture, secret: &Path) -> CapsRegistry {
    let mut caps = CapsRegistry::sealed([
        ResourceHandle::ReadDir(fixture.workspace()),
        // The probes' input is not a terminal, so the child can never reach a
        // grant prompt.
        ResourceHandle::ReadFile(PathBuf::from("/dev/null")),
        // A subshell is a child process, so the policy must admit spawning one.
        ResourceHandle::ProcessSpawn,
    ]);
    caps.deny(ResourceHandle::ReadFile(secret.to_path_buf()));
    caps
}

/// A handoff state carrying only `caps`, for a shell of the fixture's working
/// directory: the successor starts from the policy under test.
fn handoff_state(fixture: &ShellFixture, caps: CapsRegistry) -> io::Result<String> {
    let state = HandoffState {
        vars: fxhash::FxHashMap::default(),
        fns: fxhash::FxHashMap::default(),
        caps,
        reactive_pipelines: fxhash::FxHashMap::default(),
        session_id: "capability-policy".to_string(),
        cwd: fixture.workspace().to_string_lossy().to_string(),
        options: ShellOptions {
            welcome: false,
            clear_on_reload: "never".to_string(),
            ..Default::default()
        },
        hooks: fxhash::FxHashMap::default(),
        last_exit_code: 0,
        last_duration_secs: 0.0,
        last_error: None,
        undo_step: None,
        undo_command: None,
    };
    serde_json::to_string(&state).map_err(io::Error::other)
}

fn prompt(fixture: &ShellFixture) -> String {
    format!("fshell-specification {} >", fixture.workspace().display())
}

/// A readable file outside the granted directory, so the sealed registry has
/// nothing covering it.
fn outside_file(fixture: &ShellFixture) -> io::Result<PathBuf> {
    let path = fixture.root().join("outside.txt");
    std::fs::write(&path, b"outside\n")?;
    Ok(path)
}

/// A child shell's probes: the sealed registry refuses the read its grant does
/// not cover, the deny list refuses the read its grant does cover, and the
/// line reports what was read so the specification can see it was nothing.
/// The child's input is not a terminal, so no read reaches a grant prompt.
fn child_probe(outside: &Path, secret: &Path) -> String {
    format!(
        "( read line < '{}'; read other < '{}'; echo \"child-read=[$line][$other]\" ) </dev/null",
        outside.display(),
        secret.display()
    )
}

/// A POSIX subshell runs as a child `fsh` started from a handoff. It decides
/// under the parent's whole policy: the deny list and the sealed state travel
/// with the grants, so the denied read stays denied inside `( … )` and the
/// sealed session still admits only what it holds.
#[test]
fn a_subshell_child_decides_under_the_handoffs_capability_policy() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let secret = denied_secret(&fixture)?;
    let outside = outside_file(&fixture)?;
    let state = handoff_state(&fixture, sealed_policy(&fixture, &secret))?;
    let handoff = fixture.create_file("handoff.json", state.as_bytes())?;
    let terminal = fixture
        .terminal(shell_executable()?)
        .args([
            std::ffi::OsString::from("--handoff"),
            handoff.into_os_string(),
        ])
        .size(ROWS, COLUMNS)
        .spawn()?;
    terminal.wait_for_text(&prompt(&fixture), TIMEOUT)?;
    terminal.send_line(&child_probe(&outside, &secret))?;
    terminal.wait_for_text(
        "the script's approved manifest does not include it",
        TIMEOUT,
    )?;
    terminal.wait_for_text("the session's deny list includes it", TIMEOUT)?;
    terminal.wait_for_text("child-read=[][]", TIMEOUT)?;
    let screen = terminal.screen_text();
    assert!(
        !screen.contains("classified-token"),
        "the child read the denied file: {screen}"
    );
    fixture.close()
}

/// `reload --full` hands the live session to a successor `fsh`. The handoff
/// carries the whole policy, so the successor still refuses to leave strict
/// mode and still denies what the deny list names.
#[test]
fn reload_full_keeps_the_handoffs_capability_policy() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let secret = denied_secret(&fixture)?;
    let outside = outside_file(&fixture)?;
    let state = handoff_state(&fixture, sealed_policy(&fixture, &secret))?;
    let handoff = fixture.create_file("handoff.json", state.as_bytes())?;
    let prompt = prompt(&fixture);
    let terminal = fixture
        .terminal(shell_executable()?)
        .args([
            std::ffi::OsString::from("--handoff"),
            handoff.into_os_string(),
        ])
        .size(ROWS, COLUMNS)
        .spawn()?;
    terminal.wait_for_text(&prompt, TIMEOUT)?;
    terminal.send_line("caps-audit clean")?;
    terminal.wait_for_text("cannot replace its grants", TIMEOUT)?;

    terminal.send_line("reload --full")?;
    terminal.wait_for_text("  ->  restarting...", TIMEOUT)?;
    terminal.wait_for(
        |screen| {
            let text = visible_text(screen);
            text.contains("restarting...") && text.ends_with(&prompt) && screen.bracketed_paste()
        },
        TIMEOUT,
    )?;

    terminal.send_line("strict off")?;
    terminal.wait_for_text("cannot leave strict mode", TIMEOUT)?;
    terminal.send_line(&child_probe(&outside, &secret))?;
    terminal.wait_for_text(
        "the script's approved manifest does not include it",
        TIMEOUT,
    )?;
    terminal.wait_for_text("the session's deny list includes it", TIMEOUT)?;
    terminal.wait_for_text("child-read=[][]", TIMEOUT)?;
    let screen = terminal.screen_text();
    assert!(
        !screen.contains("classified-token"),
        "the successor's child read the denied file: {screen}"
    );
    fixture.close()
}

/// Resuming a saved session restores the whole capability policy: the denied
/// read stays denied and the sealed session still refuses to leave strict
/// mode, although the saved directory grant would admit the read.
#[test]
fn a_resumed_session_keeps_the_whole_capability_policy() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let secret = denied_secret(&fixture)?;
    let state = handoff_state(&fixture, sealed_policy(&fixture, &secret))?;
    let sessions = fixture.config().join("sessions");
    std::fs::create_dir_all(&sessions)?;
    std::fs::write(sessions.join("capability-policy.json"), state)?;

    let read = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--resume=capability-policy"])
        .stdin(
            format!(
                "read line < '{}'; echo \"resumed=[$line]\"\n",
                secret.display()
            )
            .into_bytes(),
        )
        .run()
        .expect("the resumed session runs");
    assert_eq!(read.status.code(), Some(0), "{read:?}");
    assert_eq!(read.capture.stdout, b"resumed=[]\n", "{read:?}");
    let stderr = String::from_utf8_lossy(&read.capture.stderr);
    assert!(stderr.contains("capability denied"), "{read:?}");
    assert!(
        stderr.contains("the session's deny list includes it"),
        "{read:?}"
    );

    let leave = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--resume=capability-policy"])
        .stdin(b"strict off\n".to_vec())
        .run()
        .expect("the resumed session runs");
    assert_eq!(leave.status.code(), Some(1), "{leave:?}");
    assert_eq!(leave.capture.stdout, b"", "{leave:?}");
    assert!(
        String::from_utf8_lossy(&leave.capture.stderr).contains("cannot leave strict mode"),
        "{leave:?}"
    );
    fixture.close()
}
