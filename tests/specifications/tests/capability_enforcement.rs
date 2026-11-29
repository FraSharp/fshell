//! Strict mode (`-s`) holds only the grants the user saved with "grant
//! always", for every way a program can reach a file: either engine, `-c` or
//! a script, a redirection or `source`.

use fshell_core::ResourceHandle;
use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessCommand;
use std::io;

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
