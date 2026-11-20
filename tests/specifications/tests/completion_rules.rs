//! `complete` declares what a command's arguments complete to: a flag, a
//! subcommand, or the choices for operands, saved for later interactive
//! shells and listed as records. `compgen` generates candidates as bash's does.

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
fn each_kind_of_rule_is_one_record() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_prints(
        &fixture,
        "complete deploy -a 'staging,production'; \
         complete deploy -s c --long config --files -d 'The settings file'; \
         complete deploy --dirs -c 'build'; \
         complete deploy -C 'ls envs | map name'; \
         complete git -c 'stash pop' -d 'Apply the last stash'; \
         complete",
        concat!(
            r#"{"command":"deploy","kind":"flag","context":"","name":"-c --config","description":"The settings file","choices":"files"}"#,
            "\n",
            r#"{"command":"deploy","kind":"operand","context":"","name":"","description":null,"choices":"staging,production"}"#,
            "\n",
            r#"{"command":"deploy","kind":"operand","context":"build","name":"","description":null,"choices":"directories"}"#,
            "\n",
            r#"{"command":"deploy","kind":"operand","context":"","name":"","description":null,"choices":"(ls envs | map name)"}"#,
            "\n",
            r#"{"command":"git","kind":"subcommand","context":"stash","name":"pop","description":"Apply the last stash","choices":null}"#,
            "\n",
        ),
    )?;
    fixture.close()
}

#[test]
fn rules_are_saved_and_erased() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_prints(&fixture, "complete deploy -F environments", "")?;
    let saved = std::fs::read_to_string(fixture.config().join("completions.toml"))?;
    assert_eq!(
        saved,
        "deploy = { subcommands = [], flags = [], dynamic_providers = [{ parent_subcmds = [], choices = \"(environments)\" }] }\n"
    );
    let output = fixture
        .command(shell_executable()?)
        .args([
            "--no-color",
            "-i",
            "-c",
            "complete --list deploy | map choices",
        ])
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        "{\"choices\":\"(environments)\"}\n",
        "an interactive shell loads the saved rules: {output:?}"
    );
    assert_prints(
        &fixture,
        "complete deploy -a x; complete --erase deploy; complete --list deploy",
        "",
    )?;
    fixture.close()
}

#[test]
fn a_rule_needs_a_command_something_to_declare_and_one_source_of_choices() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (script, status, stderr) in [
        (
            "complete -a x",
            2,
            "<command-line>:1:1: error[FSH-BLT-003]: complete: the COMMAND a rule is for is missing\n",
        ),
        (
            "complete deploy",
            2,
            "<command-line>:1:1: error[FSH-BLT-003]: complete: a rule declares a flag (`--short`, `--long`), a subcommand (`--context`) or the choices for operands\n",
        ),
        (
            "complete deploy -a x --files",
            2,
            "<command-line>:1:1: error[FSH-BLT-002]: complete: `--arguments`, `--function`, `--command`, `--files` and `--dirs` each give the choices; give one\n",
        ),
        (
            "complete --erase deploy",
            1,
            "<command-line>:1:1: error[FSH-BLT-005]: complete: deploy has no rules\n",
        ),
    ] {
        let output = run(&fixture, script)?;
        assert_eq!(output.status.code(), Some(status), "{script}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stderr),
            stderr,
            "{script}"
        );
    }
    fixture.close()
}

#[test]
fn compgen_emits_the_sorted_candidates_of_each_kind() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("src/main.rs", b"")?;
    fixture.create_directory("src/bin")?;
    assert_prints(
        &fixture,
        "compgen -W 'stop start status beta' st",
        "start\nstatus\nstop\n",
    )?;
    assert_prints(&fixture, "compgen -d src/", "src/bin/\n")?;
    assert_prints(&fixture, "compgen -f src/", "src/bin\nsrc/main.rs\n")?;
    assert_prints(&fixture, "compgen -b whi", "which\n")?;
    assert_prints(
        &fixture,
        "let release_tag = 1; compgen -v release_",
        "release_tag\n",
    )?;
    fixture.close()
}
