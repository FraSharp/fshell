//! `bind` shows the line editor's key bindings as records and changes them:
//! a chord bound to a widget, to text typed as if by hand, or to a function,
//! in the active keymap or the one `--mode` names.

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

fn assert_prints(script: &str, stdout: &str) -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, script)?;
    assert_eq!(output.status.code(), Some(0), "{script}: {output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        stdout,
        "{script}"
    );
    assert_eq!(output.capture.stderr, b"", "{script}");
    fixture.close()
}

fn assert_fails(script: &str, status: i32, stderr: &str) -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(&fixture, script)?;
    assert_eq!(output.status.code(), Some(status), "{script}: {output:?}");
    assert_eq!(output.capture.stdout, b"", "{script}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        stderr,
        "{script}"
    );
    fixture.close()
}

#[test]
fn a_chord_runs_a_widget_text_or_a_function() -> io::Result<()> {
    assert_prints(
        "bind ctrl-o kill-buffer; bind --macro ctrl-g 'git status'; \
         bind --force --function ctrl-y deploy; \
         bind | filter chord == 'ctrl-o' || chord == 'ctrl-g' || chord == 'ctrl-y'",
        concat!(
            r#"{"chord":"ctrl-g","kind":"macro","action":"git status","mode":"emacs"}"#,
            "\n",
            r#"{"chord":"ctrl-o","kind":"widget","action":"kill-buffer","mode":"emacs"}"#,
            "\n",
            r#"{"chord":"ctrl-y","kind":"function","action":"deploy","mode":"emacs"}"#,
            "\n",
        ),
    )
}

#[test]
fn a_lone_chord_shows_its_binding() -> io::Result<()> {
    assert_prints(
        "bind ctrl-o kill-buffer; bind ctrl-o",
        concat!(
            r#"{"chord":"ctrl-o","kind":"widget","action":"kill-buffer","mode":"emacs"}"#,
            "\n"
        ),
    )
}

#[test]
fn mode_names_the_keymap_and_the_switches_change_the_active_one() -> io::Result<()> {
    assert_prints(
        "bind --mode vicmd q kill-buffer; bind -M vi-normal q | map mode; \
         bind --vi; bind w kill-buffer; bind -M vi-insert w | map mode; \
         bind --emacs; bind w kill-buffer; bind w | map mode",
        concat!(
            r#"{"mode":"vi-normal"}"#,
            "\n",
            r#"{"mode":"vi-insert"}"#,
            "\n",
            r#"{"mode":"emacs"}"#,
            "\n",
        ),
    )
}

#[test]
fn remove_unbinds_and_an_unbound_chord_is_not_found() -> io::Result<()> {
    assert_fails(
        "bind ctrl-o kill-buffer; bind --remove ctrl-o; bind ctrl-o",
        1,
        "<command-line>:1:48: error[FSH-BLT-005]: bind: ctrl-o is not bound in the emacs keymap\n",
    )
}

#[test]
fn widgets_lists_every_widget_with_its_chords() -> io::Result<()> {
    assert_prints(
        "bind --widgets | filter widget == 'undo'",
        concat!(
            r#"{"widget":"undo","category":"History & Undo","emacs":"ctrl-z","vi":"u","description":"Undo last edit transaction"}"#,
            "\n"
        ),
    )
}

#[test]
fn one_action_at_a_time() -> io::Result<()> {
    assert_fails(
        "bind --emacs --widgets",
        2,
        "<command-line>:1:1: error[FSH-BLT-002]: bind: `--emacs`, `--vi`, `--widgets` and `--remove` each choose what to do; give one\n",
    )?;
    assert_fails(
        "bind --macro --function ctrl-g x",
        2,
        "<command-line>:1:1: error[FSH-BLT-002]: bind: ACTION is either text (`--macro`) or a function (`--function`)\n",
    )
}

#[test]
fn bindkey_is_bind() -> io::Result<()> {
    assert_prints(
        "bindkey ctrl-o kill-buffer; bind ctrl-o | map action",
        concat!(r#"{"action":"kill-buffer"}"#, "\n"),
    )
}

#[test]
fn a_taken_chord_is_refused_with_what_holds_it() -> io::Result<()> {
    assert_fails(
        "bind ctrl-t transpose-chars",
        2,
        "<command-line>:1:1: error[FSH-BLT-002]: bind: ctrl-t is already bound to fzf-file-widget in the emacs keymap; `--force` replaces it\n",
    )
}

#[test]
fn force_replaces_the_binding_the_chord_already_has() -> io::Result<()> {
    assert_prints(
        "bind --force ctrl-t transpose-chars; bind ctrl-t",
        concat!(
            r#"{"chord":"ctrl-t","kind":"widget","action":"transpose-chars","mode":"emacs"}"#,
            "\n"
        ),
    )
}

#[test]
fn widgets_advertise_the_chords_that_are_bound() -> io::Result<()> {
    assert_prints(
        "bind --widgets | filter widget == 'capitalize-word' || widget == 'transpose-chars' \
         || widget == 'redo' || widget == 'fzf-file-widget'",
        concat!(
            r#"{"widget":"capitalize-word","category":"Transformations","emacs":"","vi":"","description":"Capitalize next word from cursor"}"#,
            "\n",
            r#"{"widget":"transpose-chars","category":"Transformations","emacs":"","vi":"","description":"Swap adjacent characters"}"#,
            "\n",
            r#"{"widget":"redo","category":"History & Undo","emacs":"","vi":"ctrl-r","description":"Redo last undone transaction"}"#,
            "\n",
            r#"{"widget":"fzf-file-widget","category":"FZF Integration","emacs":"ctrl-t","vi":"","description":"Fuzzy select files and insert into command line"}"#,
            "\n",
        ),
    )
}
