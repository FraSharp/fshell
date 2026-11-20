//! Integration commands wire third-party tools into the shell's own hooks
//! and key bindings rather than evaluating the scripts those tools print.

use fshell_engine::Env;
use fshell_engine::keybindings::{KeyAction, KeyChord, KeyMapMode};

fn registered_environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env
}

fn run(env: &Env, name: &str) -> Result<(), String> {
    let builtin = env
        .get_builtin(name)
        .ok_or_else(|| format!("{name} is not registered"))?;
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    builtin(None, Vec::new(), env, tx.into(), None).map_err(|error| error.to_string())
}

#[tokio::test]
async fn direnv_init_applies_direnv_on_every_directory_change() -> Result<(), String> {
    let env = registered_environment();
    run(&env, "direnv_init")?;
    for event in ["chpwd", "precmd"] {
        assert_eq!(
            fshell_engine::get_hooks(event, &env),
            vec!["eval_direnv".to_string()],
            "{event}"
        );
    }
    assert!(env.get_builtin("eval_direnv").is_some());
    Ok(())
}

#[tokio::test]
async fn fzf_init_binds_its_widgets_in_the_emacs_keymap() -> Result<(), String> {
    let env = registered_environment();
    run(&env, "fzf_init")?;
    for (chord, widget) in [
        ("ctrl-t", "fzf-file-widget"),
        ("alt-c", "fzf-cd-widget"),
        ("ctrl-r", "interactive-history-search"),
    ] {
        let chord = KeyChord::parse(chord).map_err(|e| e.to_string())?;
        assert_eq!(
            env.keybindings.read().get_action(KeyMapMode::Emacs, &chord),
            Some(&KeyAction::Widget(widget.to_string())),
        );
    }
    Ok(())
}
