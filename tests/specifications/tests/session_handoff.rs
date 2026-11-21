// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `reload --full` hands the session to its successor through one file: the
//! successor reads it once and consumes it, and a file it cannot read is set
//! aside so the shell starts fresh rather than half-restored.

use fshell_core::{FxIndexMap, Val};
use fshell_engine::Env;
use fshell_engine::handoff::{HandoffState, load_handoff};
use std::io;
use ustr::ustr;

#[tokio::test]
async fn a_captured_session_comes_back_whole_and_the_file_is_consumed() -> io::Result<()> {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    let record: FxIndexMap<_, _> = [
        (ustr("name"), Val::String("handoff".into())),
        (ustr("size"), Val::Int(3)),
    ]
    .into_iter()
    .collect();
    let values = [
        ("int", Val::Int(12345)),
        ("float", Val::Float(3.125)),
        ("text", Val::String("hello".into())),
        ("flag", Val::Bool(true)),
        (
            "list",
            Val::List(vec![Val::Int(1), Val::String("two".into())]),
        ),
        ("record", Val::Map(record)),
    ];
    {
        let mut vars = env.vars.write();
        for (name, value) in &values {
            vars.insert((*name).to_string(), value.clone());
        }
    }
    fshell_engine::run_script("fn greet(name) { echo \"hi $name\" }; false", &env)
        .await
        .expect("the session is set up");
    fshell_engine::register_hook("precmd", "greet", &env).map_err(io::Error::other)?;

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("handoff.json");
    let encoded = serde_json::to_vec(&HandoffState::capture(&env)).map_err(io::Error::other)?;
    std::fs::write(&path, encoded)?;
    let state = load_handoff(&path).map_err(io::Error::other)?;

    for (name, value) in &values {
        assert_eq!(state.vars.get(*name), Some(value), "{name}");
    }
    assert!(state.fns.contains_key("greet"));
    assert_eq!(state.hooks.get("precmd"), Some(&vec!["greet".to_string()]));
    assert_eq!(state.last_exit_code, 1);
    assert_eq!(state.cwd, env.cwd().to_string_lossy());
    assert!(!path.exists(), "the handoff file is read once");
    Ok(())
}

#[test]
fn an_unreadable_handoff_is_set_aside() -> io::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("handoff.json");
    std::fs::write(&path, "{\"vars\": {\"incomplete\": ")?;
    assert!(load_handoff(&path).is_err_and(|error| error.starts_with("Failed to deserialize")));
    assert!(!path.exists());
    assert_eq!(
        std::fs::read_to_string(directory.path().join("handoff.json.corrupted"))?,
        "{\"vars\": {\"incomplete\": "
    );
    Ok(())
}

#[test]
fn a_missing_handoff_is_an_error() -> io::Result<()> {
    let directory = tempfile::tempdir()?;
    assert!(
        load_handoff(&directory.path().join("absent.json"))
            .is_err_and(|error| error.starts_with("Failed to read handoff file"))
    );
    Ok(())
}
