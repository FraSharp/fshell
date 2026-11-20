//! `vault gen` generates passwords and passphrases of the shape asked for,
//! and `vault` refuses a subcommand or operand it does not take before it
//! touches the vault.
#![cfg(feature = "vault")]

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

fn generated(fixture: &ShellFixture, script: &str) -> io::Result<String> {
    let output = run(fixture, script)?;
    assert_eq!(output.status.code(), Some(0), "{script}: {output:?}");
    assert_eq!(output.capture.stderr, b"", "{script}");
    let text = String::from_utf8_lossy(&output.capture.stdout).into_owned();
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_string())
}

#[test]
fn a_password_has_the_length_and_alphabet_asked_for() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let password = generated(&fixture, "vault gen -l 24 --no-symbols")?;
    assert_eq!(password.chars().count(), 24, "{password}");
    assert!(
        password.chars().all(|c| c.is_ascii_alphanumeric()),
        "{password}"
    );
    assert_eq!(generated(&fixture, "vault generate")?.chars().count(), 16);
    fixture.close()
}

#[test]
fn a_passphrase_has_the_words_and_separator_asked_for() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let phrase = generated(&fixture, "vault gen --passphrase -w 4 --separator space")?;
    let words: Vec<&str> = phrase.split(' ').collect();
    assert_eq!(words.len(), 4, "{phrase}");
    assert!(
        words
            .iter()
            .all(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase())),
        "{phrase}"
    );
    let hyphenated = generated(&fixture, "vault gen -w 3")?;
    assert_eq!(hyphenated.split('-').count(), 3, "{hyphenated}");
    fixture.close()
}

#[test]
fn what_vault_does_not_take_is_refused() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (script, stderr) in [
        (
            "vault gen -w 2",
            "<command-line>:1:1: error[FSH-BLT-002]: vault gen: a passphrase has at least 3 words\n",
        ),
        (
            "vault bogus",
            "<command-line>:1:1: error[FSH-BLT-002]: vault: unknown subcommand `bogus`\n  help: usage: vault [COMMAND]\n",
        ),
        (
            "vault get",
            "<command-line>:1:1: error[FSH-BLT-003]: vault get: missing operand ENTRY\n  help: usage: vault get ENTRY\n",
        ),
    ] {
        let output = run(&fixture, script)?;
        assert_eq!(output.status.code(), Some(2), "{script}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stderr),
            stderr,
            "{script}"
        );
    }
    assert!(!fixture.config().join("vault.enc").exists());
    fixture.close()
}
