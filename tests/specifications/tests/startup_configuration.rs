//! What a shell runs before its first command, and what it keeps for later
//! shells: options, aliases and hooks saved on request to `settings.toml`,
//! functions saved to `functions/`, and `init.fsh`, which the shell only reads.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use std::io;
use std::path::PathBuf;

fn fsh(fixture: &ShellFixture, args: &[&str]) -> io::Result<ProcessOutput> {
    fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym"])
        .args(args)
        .run()
        .map_err(io::Error::other)
}

fn assert_output(output: &ProcessOutput, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stdout),
        stdout,
        "{output:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.capture.stderr),
        stderr,
        "{output:?}"
    );
}

fn settings_path(fixture: &ShellFixture) -> PathBuf {
    fixture.config().join("settings.toml")
}

fn settings(fixture: &ShellFixture) -> io::Result<String> {
    std::fs::read_to_string(settings_path(fixture))
}

fn write_settings(fixture: &ShellFixture, text: &str) -> io::Result<()> {
    std::fs::write(settings_path(fixture), text)
}

/// The configuration directory's entries, other than what every shell keeps
/// there for itself (history).
fn configuration_files(fixture: &ShellFixture) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(fixture.config())? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !name.starts_with("history.db") {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

#[test]
fn commands_and_scripts_never_write_the_configuration() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let changes = "setopt pipefail\nset sort_max_items 500\nalias ll = ls -la\ntheme set nord\n\
        fn stamp() { echo }\nhook precmd stamp\nconfig set prompt '> '";
    fixture.create_file("changes.fsh", changes.as_bytes())?;
    for args in [
        &["--native", "-c", changes][..],
        &["--native", "changes.fsh"],
        &["--native", "-i", "-c", changes],
    ] {
        let output = fsh(&fixture, args)?;
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
    }
    assert_eq!(configuration_files(&fixture)?, Vec::<String>::new());
    fixture.close()
}

#[test]
fn saved_options_reach_later_interactive_shells_only() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = fsh(
        &fixture,
        &[
            "--native",
            "-c",
            "setopt --save pipefail\nconfig set --save sort_max_items 500000",
        ],
    )?;
    assert_output(&output, 0, "", "");
    assert_eq!(
        settings(&fixture)?,
        "[options]\npipefail = true\nsort_max_items = 500000\n"
    );
    let read = "echo $options.pipefail $options.sort_max_items";
    assert_output(
        &fsh(&fixture, &["--native", "-i", "-c", read])?,
        0,
        "true 500000\n",
        "",
    );
    assert_output(
        &fsh(&fixture, &["--native", "-c", read])?,
        0,
        "false 100000\n",
        "",
    );
    fixture.close()
}

#[test]
fn saving_an_option_keeps_the_rest_of_the_file() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    write_settings(
        &fixture,
        "# kept by hand\n[options]\npipefail = true # fail early\n\n[aliases]\nll = \"ls -la\"\n",
    )?;
    assert_output(
        &fsh(&fixture, &["--native", "-c", "setopt --save notify"])?,
        0,
        "",
        "",
    );
    assert_eq!(
        settings(&fixture)?,
        "# kept by hand\n[options]\npipefail = true # fail early\nnotify = true\n\n[aliases]\nll = \"ls -la\"\n"
    );
    fixture.close()
}

#[test]
fn an_option_saved_at_its_default_leaves_the_file() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    write_settings(&fixture, "[options]\npipefail = true\nnotify = true\n")?;
    assert_output(
        &fsh(
            &fixture,
            &[
                "--native",
                "-c",
                "unsetopt --save pipefail\nconfig forget notify",
            ],
        )?,
        0,
        "",
        "",
    );
    assert_eq!(settings(&fixture)?, "");
    fixture.close()
}

#[test]
fn saving_the_welcome_option_off_writes_it_and_saving_the_default_removes_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_output(
        &fsh(&fixture, &["--native", "-c", "unsetopt --save welcome"])?,
        0,
        "",
        "",
    );
    assert_eq!(settings(&fixture)?, "[options]\nwelcome = false\n");

    assert_output(
        &fsh(&fixture, &["--native", "-c", "setopt --save welcome"])?,
        0,
        "",
        "",
    );
    assert_eq!(settings(&fixture)?, "");
    fixture.close()
}

#[test]
fn an_option_of_one_session_cannot_be_saved() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for program in [
        "setopt --save noexec",
        "config set --save xtrace on",
        "config save errexit",
    ] {
        let output = fsh(&fixture, &["--native", "-c", program])?;
        assert_eq!(output.status.code(), Some(2), "{program}: {output:?}");
        assert_eq!(output.capture.stdout, b"", "{program}: {output:?}");
    }
    let output = fsh(&fixture, &["--native", "-c", "config set --save xtrace on"])?;
    assert_output(
        &output,
        2,
        "",
        "<command-line>:1:1: error[FSH-BLT-002]: xtrace applies to this session only and cannot be saved\n",
    );
    assert_eq!(configuration_files(&fixture)?, Vec::<String>::new());
    fixture.close()
}

#[test]
fn saved_aliases_keep_their_exact_text() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_output(
        &fsh(
            &fixture,
            &["--native", "-c", "alias --save show = 'echo \"$HOME\" {x}'"],
        )?,
        0,
        "",
        "",
    );
    assert_eq!(
        settings(&fixture)?,
        "[aliases]\nshow = 'echo \"$HOME\" {x}'\n"
    );
    assert_output(
        &fsh(&fixture, &["--native", "-i", "-c", "alias show"])?,
        0,
        "alias show = \"echo \\\"\\$HOME\\\" \\{x\\}\"\n",
        "",
    );
    fixture.close()
}

#[test]
fn saving_an_existing_alias_and_deleting_a_saved_one() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_output(
        &fsh(
            &fixture,
            &["--native", "-c", "alias ll = ls -la\nalias --save ll"],
        )?,
        0,
        "",
        "",
    );
    assert_eq!(settings(&fixture)?, "[aliases]\nll = \"ls -la\"\n");
    assert_output(
        &fsh(&fixture, &["--native", "-c", "alias --delete ll --save"])?,
        0,
        "",
        "",
    );
    assert_eq!(settings(&fixture)?, "");
    fixture.close()
}

#[test]
fn funcsave_keeps_one_file_per_function() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let saved = fixture.config().join("functions").join("greet.fsh");
    assert_output(
        &fsh(
            &fixture,
            &[
                "--native",
                "-c",
                "fn greet() { echo hello }\nfuncsave greet\nfn greet() { echo hi }\nfuncsave greet",
            ],
        )?,
        0,
        "",
        "",
    );
    assert_eq!(
        std::fs::read_to_string(&saved)?,
        "fn greet() {\n    echo hi\n}\n"
    );
    assert_output(
        &fsh(&fixture, &["--native", "-i", "-c", "greet"])?,
        0,
        "hi\n",
        "",
    );
    assert_output(
        &fsh(&fixture, &["--native", "-c", "funcsave --delete greet"])?,
        0,
        "",
        "",
    );
    assert!(!saved.exists());
    fixture.close()
}

#[test]
fn a_saved_hook_runs_its_saved_function() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_output(
        &fsh(
            &fixture,
            &[
                "--native",
                "-c",
                "fn bye() { echo bye }\nfuncsave bye\nhook --save exit bye",
            ],
        )?,
        0,
        "bye\n",
        "",
    );
    assert_eq!(settings(&fixture)?, "[hooks]\nexit = [\"bye\"]\n");
    assert_output(
        &fsh(&fixture, &["--native", "-i", "-c", "echo hi"])?,
        0,
        "hi\nbye\n",
        "",
    );
    fixture.close()
}

#[test]
fn init_fsh_runs_last_and_sees_what_was_saved() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    write_settings(
        &fixture,
        "[options]\npipefail = true\nnotify = true\n[aliases]\ngreeting = \"echo hi\"\n",
    )?;
    std::fs::create_dir(fixture.config().join("functions"))?;
    std::fs::write(
        fixture.config().join("functions").join("twice.fsh"),
        "fn twice(x) { return $x * 2 }\n",
    )?;
    std::fs::write(
        fixture.config().join("init.fsh"),
        "unsetopt pipefail\nlet doubled = twice(21)\n",
    )?;
    assert_output(
        &fsh(
            &fixture,
            &[
                "--native",
                "-i",
                "-c",
                "echo $options.pipefail $options.notify $doubled\ngreeting",
            ],
        )?,
        0,
        "false true 42\nhi\n",
        "",
    );
    fixture.close()
}

#[test]
fn startup_reports_and_skips_what_it_cannot_apply() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    write_settings(
        &fixture,
        "[alias]\nx = \"y\"\n[options]\nfrobnicate = 1\nxtrace = true\nsort_max_items = \"many\"\nnotify = true\n[hooks]\nprecmd = [\"missing\"]\n",
    )?;
    let path = settings_path(&fixture);
    let path = path.display();
    assert_output(
        &fsh(&fixture, &["--native", "-i", "-c", "echo $options.notify"])?,
        0,
        "true\n",
        &format!(
            "error[FSH-CFG-001]: {path}: alias: unknown section; expected one of options, aliases, hooks\n\
             error[FSH-CFG-001]: {path}: options.frobnicate: unknown option\n\
             error[FSH-CFG-001]: {path}: options.xtrace: applies to one session only and is not applied at startup\n\
             error[FSH-CFG-001]: {path}: options.sort_max_items: sort_max_items takes an integer, not 'many'\n\
             error[FSH-CFG-001]: {path}: hooks.precmd: function 'missing' is not defined\n"
        ),
    );
    fixture.close()
}

/// A saved `sandbox_mode = "prompt"` is a configuration error that names its
/// replacement; startup reports it and keeps the mode the default gives.
#[test]
fn a_saved_sandbox_mode_that_no_longer_exists_is_reported_with_its_replacement() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    write_settings(&fixture, "[options]\nsandbox_mode = \"prompt\"\n")?;
    let path = settings_path(&fixture);
    let path = path.display();
    assert_output(
        &fsh(
            &fixture,
            &["--native", "-i", "-c", "echo $options.sandbox_mode"],
        )?,
        0,
        "read-only-system\n",
        &format!(
            "error[FSH-CFG-001]: {path}: options.sandbox_mode: sandbox_mode 'prompt' is not a sandbox mode\n  \
             help: Use read-only-system; a sandboxed command no longer asks before it runs.\n"
        ),
    );
    fixture.close()
}

#[test]
fn a_settings_file_that_does_not_parse_is_never_overwritten() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    write_settings(&fixture, "[options\n")?;
    let output = fsh(&fixture, &["--native", "-i", "-c", "echo started"])?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"started\n", "{output:?}");
    let prefix = format!(
        "error[FSH-CFG-001]: {}: TOML parse error",
        settings_path(&fixture).display()
    );
    assert!(
        String::from_utf8_lossy(&output.capture.stderr).starts_with(&prefix),
        "{output:?}"
    );
    let output = fsh(&fixture, &["--native", "-c", "setopt --save pipefail"])?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(settings(&fixture)?, "[options\n");
    fixture.close()
}

#[test]
fn shells_saving_at_once_all_keep_their_change() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let options = [
        "pipefail",
        "notify",
        "autopushd",
        "cdable_vars",
        "histignoredups",
        "quiet_aliases",
        "nullglob",
        "nocaseglob",
    ];
    let outputs = std::thread::scope(|scope| {
        let saves: Vec<_> = options
            .iter()
            .map(|option| {
                let fixture = &fixture;
                scope.spawn(move || {
                    fsh(
                        fixture,
                        &["--native", "-c", &format!("setopt --save {option}")],
                    )
                })
            })
            .collect();
        saves
            .into_iter()
            .map(|save| save.join().map_err(|_| io::Error::other("a save panicked")))
            .collect::<io::Result<Vec<_>>>()
    })?;
    for output in outputs {
        assert_output(&output?, 0, "", "");
    }
    let saved = settings(&fixture)?;
    let mut lines: Vec<&str> = saved.lines().collect();
    lines.sort_unstable();
    let mut expected: Vec<String> = options.iter().map(|o| format!("{o} = true")).collect();
    expected.push("[options]".into());
    expected.sort_unstable();
    assert_eq!(lines, expected);
    fixture.close()
}

#[test]
fn config_reload_restores_saved_options_and_keeps_session_ones() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    write_settings(&fixture, "[options]\npipefail = true\n")?;
    assert_output(
        &fsh(
            &fixture,
            &[
                "--native",
                "-i",
                "-c",
                "unsetopt pipefail\nsetopt notify\nset -e\nconfig reload\n\
                 echo $options.pipefail $options.notify $options.errexit",
            ],
        )?,
        0,
        "true false true\n",
        "",
    );
    fixture.close()
}

#[test]
fn options_are_readable_and_current_in_every_mode() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file(
        "options.fsh",
        b"echo $options.errexit\nset -e\necho $options.errexit\n",
    )?;
    assert_output(
        &fsh(&fixture, &["--native", "options.fsh"])?,
        0,
        "false\ntrue\n",
        "",
    );
    let output = fsh(&fixture, &["--native", "-c", "let options = 1"])?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    fixture.close()
}

#[test]
fn the_options_screen_needs_an_interactive_shell() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_output(
        &fsh(&fixture, &["--native", "-c", "config tui"])?,
        1,
        "",
        "<command-line>:1:1: error[FSH-GEN-001]: config tui: interactive configuration is only available in an interactive REPL session\n",
    );
    fixture.close()
}

#[test]
fn interactive_shells_source_host_rc_files_only_when_named() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    std::fs::write(fixture.home().join(".bashrc"), "export FROM_BASHRC=yes\n")?;
    std::fs::write(fixture.home().join(".zshrc"), "export FROM_ZSHRC=yes\n")?;
    let read = "printf '%s|%s\\n' \"$FROM_BASHRC\" \"$FROM_ZSHRC\"";
    assert_output(&fsh(&fixture, &["-i", "-c", read])?, 0, "|\n", "");
    write_settings(&fixture, "[options]\nhost_rc = [\"~/.bashrc\"]\n")?;
    assert_output(&fsh(&fixture, &["-i", "-c", read])?, 0, "yes|\n", "");
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "-i"])
        .stdin(read.as_bytes().to_vec())
        .run()
        .map_err(io::Error::other)?;
    assert_output(&output, 0, "yes|\n", "");
    fixture.close()
}

#[test]
fn login_shells_source_the_first_bash_profile_then_zprofile() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    for (name, mark) in [
        (".bash_login", "BASH_LOGIN"),
        (".profile", "PROFILE"),
        (".zprofile", "ZPROFILE"),
    ] {
        std::fs::write(fixture.home().join(name), format!("export {mark}=yes\n"))?;
    }
    let output = fsh(
        &fixture,
        &[
            "-l",
            "-c",
            "printf '%s|%s|%s\\n' \"$BASH_LOGIN\" \"$PROFILE\" \"$ZPROFILE\"",
        ],
    )?;
    // `/etc/profile` also runs, so only the user's markers are this
    // specification's contract.
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"yes||yes\n", "{output:?}");
    fixture.close()
}

#[test]
fn an_init_fsh_failure_keeps_its_code_and_location() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let init = fixture.config().join("init.fsh");
    std::fs::write(&init, "let r = 1 / 0\n")?;
    assert_output(
        &fsh(&fixture, &["--native", "-i", "-c", "echo after"])?,
        0,
        "after\n",
        &format!(
            "{}:1:9: error[FSH-MATH-001]: division by zero\n",
            init.display()
        ),
    );
    fixture.close()
}

#[test]
fn a_startup_file_that_fails_is_named_and_startup_goes_on() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let profile = fixture.home().join(".profile");
    std::fs::write(&profile, "if then\n")?;
    let output = fsh(&fixture, &["-l", "-c", "echo after"])?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"after\n", "{output:?}");
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    // `/etc/profile` also runs, so only this file's report is pinned.
    let expected = format!("{}: line 1: syntax error", profile.display());
    assert!(stderr.lines().any(|line| line == expected), "{output:?}");
    fixture.close()
}

/// The files `-l` and `-i` each add, observed through one marker per file.
fn startup_marks(fixture: &ShellFixture, args: &[&str]) -> io::Result<ProcessOutput> {
    std::fs::write(fixture.home().join(".profile"), "export LOGIN_MARK=login\n")?;
    std::fs::write(fixture.home().join(".bashrc"), "export RC_MARK=rc\n")?;
    write_settings(fixture, "[options]\nhost_rc = [\"~/.bashrc\"]\n")?;
    std::fs::write(
        fixture.config().join("init.fsh"),
        "let INIT_MARK = \"init\"\n",
    )?;
    let mut all = args.to_vec();
    all.extend([
        "-c",
        "printf '%s|%s|%s\\n' \"$LOGIN_MARK\" \"$RC_MARK\" \"$INIT_MARK\"",
    ]);
    fsh(fixture, &all)
}

/// Editors, tmux and direnv read the user's environment by running
/// `"$SHELL" -l -i -c '...'`, which must run every startup layer first.
#[test]
fn a_login_interactive_command_runs_every_startup_layer() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = startup_marks(&fixture, &["-l", "-i"])?;
    // `/etc/profile` also runs, so its stderr is not this specification's.
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"login|rc|init\n", "{output:?}");
    fixture.close()
}

#[test]
fn each_flag_adds_only_its_own_startup_layer() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_output(&startup_marks(&fixture, &["-i"])?, 0, "|rc|init\n", "");
    assert_output(&startup_marks(&fixture, &[])?, 0, "||\n", "");
    let output = startup_marks(&fixture, &["-l"])?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"login||\n", "{output:?}");
    fixture.close()
}

#[test]
fn fsh_login_tells_scripts_and_commands_how_the_shell_started() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("login.fsh", b"echo $FSH_LOGIN\n")?;
    for (args, stdout) in [
        (&["--native", "login.fsh"][..], "false\n"),
        (&["--native", "-l", "login.fsh"], "true\n"),
        (&["--native", "-c", "echo $FSH_LOGIN"], "false\n"),
        (&["--native", "-l", "-c", "echo $FSH_LOGIN"], "true\n"),
    ] {
        let output = fsh(&fixture, args)?;
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.capture.stdout),
            stdout,
            "{args:?}: {output:?}"
        );
    }
    fixture.close()
}

#[test]
fn a_prompt_layout_that_does_not_parse_is_named() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let layout = fixture.config().join("prompt.toml");
    std::fs::write(&layout, "[[left]\n")?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native", "-i"])
        .stdin(b"echo started\n".to_vec())
        .run()
        .map_err(io::Error::other)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.capture.stdout, b"started\n", "{output:?}");
    let stderr = String::from_utf8_lossy(&output.capture.stderr);
    assert_eq!(
        stderr.lines().next().unwrap_or_default(),
        format!(
            "error[FSH-CFG-001]: {}: TOML parse error at line 1, column 8",
            layout.display()
        ),
        "{output:?}"
    );
    assert_eq!(std::fs::read(&layout)?, b"[[left]\n");
    fixture.close()
}

/// A `caps.json` the shell cannot parse is a configuration problem it reports,
/// not a set of grants that silently disappears: the shell still runs, with the
/// grants it could read (none here).
#[test]
fn a_caps_file_that_does_not_parse_is_reported() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let caps = fixture.config().join("caps.json");
    std::fs::write(&caps, "{")?;
    fixture.create_file("start.fsh", b"echo started\n")?;
    assert_output(
        &fsh(&fixture, &["--native", "start.fsh"])?,
        0,
        "started\n",
        &format!(
            "error[FSH-CFG-001]: {}: invalid type: map, expected a sequence at line 1 column 0\n",
            caps.display()
        ),
    );
    fixture.close()
}

/// The file is read once per invocation, so `--strict` — which holds exactly
/// the saved grants — does not report the same problem a second time, and
/// holds nothing.
#[test]
fn a_caps_file_that_does_not_parse_is_reported_once_under_strict() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let caps = fixture.config().join("caps.json");
    std::fs::write(&caps, "{")?;
    fixture.create_file("start.fsh", b"echo started\n")?;
    assert_output(
        &fsh(&fixture, &["--strict", "--native", "start.fsh"])?,
        0,
        "started\n",
        &format!(
            "error[FSH-CFG-001]: {}: invalid type: map, expected a sequence at line 1 column 0\n",
            caps.display()
        ),
    );
    fixture.close()
}

/// The `alias` builtin's notices are diagnostics with codes, so they obey the
/// configured format and colour instead of being hand-printed.
#[test]
fn alias_notices_are_diagnostics() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_output(
        &fsh(
            &fixture,
            &[
                "--native",
                "-c",
                "alias echo = 'true'\nalias ll = 'ls'\nalias ll = 'ls -l'",
            ],
        )?,
        0,
        "",
        "warning[FSH-BLT-009]: alias 'echo' shadows builtin; it will be ignored\n\
         note[FSH-BLT-010]: alias 'll' redefined: \"ls\"\n",
    );
    fixture.close()
}

/// `config set` changes the running session only, and `config get` reads the
/// value back, by its full name or its short one.
#[test]
fn config_set_changes_the_session_and_config_get_reads_it_back() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = fsh(
        &fixture,
        &[
            "--native",
            "-c",
            "config set options.autocd true; config get options.autocd; \
             config set autocd false; config get autocd",
        ],
    )?;
    assert_output(&output, 0, "true\nfalse\n", "");
    assert_eq!(configuration_files(&fixture)?, Vec::<String>::new());
    fixture.close()
}

/// `hook` registers a function on an event, lists every registration in the
/// form that registers it, and `-d` removes one.
#[test]
fn hook_registers_lists_and_removes_a_function() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = fsh(
        &fixture,
        &[
            "--native",
            "-c",
            "hook precmd pwd; hook chpwd pwd; hook; hook -d precmd pwd; echo ---; hook",
        ],
    )?;
    assert_output(
        &output,
        0,
        "hook precmd pwd\nhook chpwd pwd\n---\nhook chpwd pwd\n",
        "",
    );
    fixture.close()
}
