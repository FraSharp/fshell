//! Every shell option is read, set and checked by name through `Env`, and
//! `$options` always shows their current values.

use fshell_core::diagnostic::ErrorCode;
use fshell_core::{FxIndexMap, Val};
use fshell_engine::{Env, ShellOptions};
use ustr::ustr;

fn text(value: &str) -> Val {
    Val::String(value.to_string())
}

fn texts(values: &[&str]) -> Val {
    Val::List(values.iter().map(|value| text(value)).collect())
}

fn record(entries: &[(&str, &str)]) -> Val {
    let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
    for (key, value) in entries {
        map.insert(ustr(key), text(value));
    }
    Val::Map(map)
}

#[test]
fn every_kind_of_option_reads_back_what_it_was_set_to() {
    let env = Env::for_command();
    for (key, value) in [
        ("pipefail", Val::Bool(true)),
        ("autocd", Val::Bool(false)),
        ("sort_max_items", Val::Int(500_000)),
        ("sandbox_mode", text("read-only-system")),
        ("error_format", text("compact")),
        ("error_color", text("always")),
        ("ascii", Val::Bool(true)),
        ("welcome", Val::Bool(false)),
        ("suggestion_mode", text("blocking")),
        ("clear_on_reload", text("never")),
        ("session_restore", text("auto")),
        ("disabled_builtins", texts(&["ls", "grep"])),
        ("host_rc", texts(&["~/.bashrc", "/etc/bash.bashrc"])),
        ("command_binaries", record(&[("grep", "/opt/bin/rg")])),
        ("prompt", text("> ")),
        ("prompt_right", text("{cwd}")),
        ("keybinding", text("vi")),
    ] {
        env.set_option(key, &value).expect(key);
        assert_eq!(env.option_value(key).expect(key), value, "{key}");
    }
}

#[test]
fn words_and_numbers_given_as_text_are_converted() {
    let env = Env::for_command();
    env.set_option("notify", &text("on")).expect("on");
    env.set_option("sort_max_items", &text("200"))
        .expect("an integer as text");
    env.set_option("disabled_builtins", &text("ls, grep"))
        .expect("comma-separated words");
    assert_eq!(env.option_value("notify").expect("notify"), Val::Bool(true));
    assert_eq!(
        env.option_value("options.sort_max_items")
            .expect("prefixed key"),
        Val::Int(200)
    );
    assert_eq!(
        env.option_value("disabled_builtins").expect("list"),
        texts(&["ls", "grep"])
    );
}

#[test]
fn an_invalid_value_is_refused_and_changes_nothing() {
    let env = Env::for_command();
    for (key, value, message) in [
        (
            "pipefail",
            text("maybe"),
            "pipefail takes on or off, not 'maybe'",
        ),
        (
            "sort_max_items",
            Val::Int(1),
            "sort_max_items must be between 100 and 10000000",
        ),
        (
            "sandbox_mode",
            text("loose"),
            "sandbox_mode 'loose' is not a sandbox mode; use one of off, read-only-system, isolated, monitor",
        ),
        (
            "host_rc",
            text(".bashrc"),
            "host_rc files are absolute or start with ~/, not '.bashrc'",
        ),
        (
            "keybinding",
            text("ed"),
            "keybinding must be one of emacs, vi, not 'ed'",
        ),
        (
            "no_such_option",
            Val::Bool(true),
            "unknown option 'no_such_option'",
        ),
    ] {
        let before = env.options_record();
        let error = env.set_option(key, &value).expect_err(key);
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{key}");
        assert_eq!(error.to_string(), message, "{key}");
        assert_eq!(env.options_record(), before, "{key}");
    }
}

/// The sandbox vocabulary is one typed list: every spelling it accepts
/// reaches its mode, and the option reads back the canonical name.
#[test]
fn every_accepted_sandbox_mode_spelling_reaches_its_mode() {
    assert_eq!(
        ShellOptions::default_value("sandbox_mode"),
        Some(text("read-only-system"))
    );
    let env = Env::for_command();
    for (spelling, canonical) in [
        ("off", "off"),
        ("read-only-system", "read-only-system"),
        ("deny-all", "read-only-system"),
        ("isolated", "isolated"),
        ("monitor", "monitor"),
    ] {
        env.set_option("sandbox_mode", &text(spelling))
            .expect(spelling);
        assert_eq!(
            env.option_value("sandbox_mode").expect("sandbox_mode"),
            text(canonical),
            "{spelling}"
        );
    }
}

/// `prompt` was a sandbox mode; it is refused with a configuration error
/// naming the replacement, and the current mode stays.
#[test]
fn the_removed_prompt_sandbox_mode_is_a_configuration_error() {
    let env = Env::for_command();
    env.set_option("sandbox_mode", &text("isolated"))
        .expect("isolated");
    let error = env
        .set_option("sandbox_mode", &text("prompt"))
        .expect_err("prompt is not a mode");
    assert_eq!(error.code(), ErrorCode::ConfigurationError);
    assert_eq!(
        error.message(),
        "sandbox_mode 'prompt' is not a sandbox mode"
    );
    assert_eq!(
        error.help(),
        Some("Use read-only-system; a sandboxed command no longer asks before it runs.")
    );
    assert_eq!(
        env.option_value("sandbox_mode").expect("sandbox_mode"),
        text("isolated")
    );
}

/// The security reference's mode table is the vocabulary the parser accepts.
#[test]
fn the_security_reference_lists_the_modes_the_parser_accepts() {
    let document = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/SECURITY.md"),
    )
    .expect("the security reference");
    let listed: Vec<&str> = document
        .lines()
        .skip_while(|line| *line != "| `sandbox_mode` | effect |")
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            line.split('|')
                .nth(1)
                .expect("a mode cell")
                .trim()
                .trim_matches('`')
        })
        .collect();
    assert_eq!(listed, fshell_core::sandbox::SandboxMode::NAMES);
}

#[test]
fn the_options_record_holds_every_option_at_its_current_value() {
    let env = Env::for_command();
    env.set_option("pipefail", &Val::Bool(true))
        .expect("pipefail");
    let Val::Map(options) = env.options_record() else {
        unreachable!("the options record is a record");
    };
    let keys: Vec<&str> = options.keys().map(|key| key.as_str()).collect();
    assert_eq!(keys, ShellOptions::keys().collect::<Vec<_>>());
    assert_eq!(options.get(&ustr("pipefail")), Some(&Val::Bool(true)));
    for key in ShellOptions::keys().filter(|key| *key != "pipefail") {
        assert_eq!(
            options.get(&ustr(key)),
            ShellOptions::default_value(key).as_ref(),
            "{key}"
        );
    }
}

#[test]
fn only_the_options_describing_one_session_are_session_only() {
    let session_only: Vec<&str> = ShellOptions::keys()
        .filter(|key| ShellOptions::is_session_only(key))
        .collect();
    assert_eq!(session_only, ["errexit", "noexec", "xtrace", "verbose"]);
}

#[test]
fn resetting_saveable_options_keeps_the_session_only_ones() {
    let env = Env::for_command();
    env.set_option("pipefail", &Val::Bool(true))
        .expect("pipefail");
    env.set_option("prompt", &text("> ")).expect("prompt");
    env.set_option("xtrace", &Val::Bool(true)).expect("xtrace");
    env.reset_saveable_options().expect("reset");
    assert_eq!(
        env.option_value("pipefail").expect("pipefail"),
        Val::Bool(false)
    );
    assert_eq!(env.option_value("prompt").expect("prompt"), text(""));
    assert_eq!(env.option_value("xtrace").expect("xtrace"), Val::Bool(true));
}
