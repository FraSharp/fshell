//! The keymap registry binds its defaults for real and refuses a chord that
//! already runs another action. The defaults it installs are the whole of what
//! a fresh shell advertises: `bind` and `bind --widgets` read the same
//! registry, so a chord with no default is a chord nothing claims.

use fshell_engine::keybindings::{
    BindError, BindOutcome, Conflict, KeyAction, KeyChord, KeyMapMode, KeybindingRegistry,
    default_bindings,
};

fn chord(text: &str) -> KeyChord {
    KeyChord::parse(text).expect("the chord parses")
}

fn widget(name: &str) -> KeyAction {
    KeyAction::Widget(name.to_string())
}

#[test]
fn a_fresh_registry_binds_exactly_the_defaults() {
    let registry = KeybindingRegistry::new();
    for default in default_bindings() {
        assert_eq!(
            registry.get_action(default.mode, &chord(default.chord)),
            Some(&widget(default.widget)),
            "{} in {}",
            default.chord,
            default.mode
        );
    }
    for mode in [
        KeyMapMode::Emacs,
        KeyMapMode::ViInsert,
        KeyMapMode::ViNormal,
        KeyMapMode::ViVisual,
    ] {
        let installed = registry.list_bindings(mode).len();
        let defaults = default_bindings()
            .iter()
            .filter(|default| default.mode == mode)
            .count();
        assert_eq!(
            installed, defaults,
            "the {mode} keymap binds only its defaults"
        );
    }
}

#[test]
fn a_taken_chord_is_refused_and_names_both_actions() {
    let mut registry = KeybindingRegistry::new();
    let error = registry
        .bind(KeyMapMode::Emacs, "ctrl-t", widget("transpose-chars"))
        .expect_err("ctrl-t already runs fzf-file-widget");
    assert_eq!(
        error,
        BindError::Conflict(Conflict {
            mode: KeyMapMode::Emacs,
            chord: chord("ctrl-t"),
            bound: widget("fzf-file-widget"),
            rejected: widget("transpose-chars"),
        })
    );
    assert_eq!(
        error.to_string(),
        "ctrl-t is already bound to fzf-file-widget in the emacs keymap"
    );
    assert_eq!(
        registry.get_action(KeyMapMode::Emacs, &chord("ctrl-t")),
        Some(&widget("fzf-file-widget"))
    );
}

#[test]
fn the_readline_transformations_keep_no_default_but_stay_bindable() {
    let mut registry = KeybindingRegistry::new();
    for name in [
        "transpose-chars",
        "capitalize-word",
        "upcase-word",
        "downcase-word",
        "transpose-words",
    ] {
        assert!(
            registry
                .find_chords_for_widget(KeyMapMode::Emacs, name)
                .is_empty(),
            "{name} has no default chord"
        );
    }
    assert_eq!(
        registry.bind(KeyMapMode::Emacs, "alt-t", widget("transpose-words")),
        Ok(BindOutcome::Bound)
    );
    assert_eq!(
        registry.find_chords_for_widget(KeyMapMode::Emacs, "transpose-words"),
        vec!["alt-t".to_string()]
    );
}

#[test]
fn forcing_replaces_and_reports_what_it_displaced() {
    let mut registry = KeybindingRegistry::new();
    assert_eq!(
        registry.bind_forced(
            KeyMapMode::Emacs,
            "ctrl-t",
            widget("transpose-chars"),
            "the specification forces the replacement",
        ),
        Ok(BindOutcome::Replaced {
            old: widget("fzf-file-widget"),
        })
    );
    assert_eq!(
        registry.get_action(KeyMapMode::Emacs, &chord("ctrl-t")),
        Some(&widget("transpose-chars"))
    );
    assert_eq!(
        registry.bind_forced(
            KeyMapMode::Emacs,
            "alt-t",
            widget("transpose-words"),
            "the specification forces the replacement",
        ),
        Ok(BindOutcome::Bound)
    );
}

#[test]
fn binding_the_action_a_chord_already_runs_is_not_a_conflict() {
    let mut registry = KeybindingRegistry::new();
    assert_eq!(
        registry.bind(KeyMapMode::Emacs, "ctrl-t", widget("fzf-file-widget")),
        Ok(BindOutcome::Bound)
    );
}

#[test]
fn an_unparsable_chord_is_refused_before_the_keymap_is_touched() {
    let mut registry = KeybindingRegistry::new();
    assert_eq!(
        registry.bind(KeyMapMode::Emacs, "ctrl-nope", widget("kill-line")),
        Err(BindError::Chord("unknown key code: \"nope\"".to_string()))
    );
}
