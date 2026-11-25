//! A mistyped command is corrected by the nearest name, and an equal edit
//! distance is decided by what the name is: the user's own definitions before
//! builtins, and builtins before an executable on `PATH`.

use fshell_engine::{Env, get_suggested_command, refresh_path_cache_blocking};
use std::io;
use std::os::unix::fs::PermissionsExt;

#[test]
fn an_alias_wins_a_tie_with_a_builtin() {
    let env = Env::new();
    env.register_builtin("kill", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    env.register_alias("ll", "ls -l");

    // `llll` is two edits from both the alias `ll` and the builtin `kill`.
    assert_eq!(
        get_suggested_command("llll", &env, None),
        Some("ll".to_string())
    );
}

#[test]
fn a_nearer_builtin_beats_a_farther_user_definition() {
    let env = Env::new();
    env.register_builtin("git", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    env.register_alias("gtixx", "git status");

    // `gti` is one edit from `git` and two from `gtixx`: distance decides,
    // and only a tie then prefers the user's definition.
    assert_eq!(
        get_suggested_command("gti", &env, None),
        Some("git".to_string())
    );
}

#[test]
fn a_function_wins_a_tie_with_a_builtin() {
    let env = Env::new();
    env.register_builtin("cat", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    env.fns
        .write()
        .insert("car".to_string(), Default::default());

    // `ca` is one edit from both names.
    assert_eq!(
        get_suggested_command("ca", &env, None),
        Some("car".to_string())
    );
}

#[test]
fn a_builtin_wins_a_tie_with_a_path_executable() -> io::Result<()> {
    let directory = tempfile::tempdir()?;
    let executable = directory.path().join("gti2");
    std::fs::write(&executable, "#!/bin/sh\n")?;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))?;
    let path = directory.path().display().to_string();

    let env = Env::new();
    refresh_path_cache_blocking(Some(&path), &env.cwd());
    env.register_builtin("git", std::sync::Arc::new(|_, _, _, _, _| Ok(())));

    // `gti` is one edit from both names.
    assert_eq!(
        get_suggested_command("gti", &env, Some(&path)),
        Some("git".to_string())
    );
    Ok(())
}

#[test]
fn a_shorter_name_then_lexicographic_order_decide_a_tie() {
    let env = Env::new();
    env.register_builtin("cart", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    env.register_builtin("card", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    env.register_builtin("car", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    assert_eq!(
        get_suggested_command("ca", &env, None),
        Some("car".to_string())
    );

    let env = Env::new();
    env.register_builtin("cart", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    env.register_builtin("card", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    assert_eq!(
        get_suggested_command("carx", &env, None),
        Some("card".to_string())
    );
}

#[test]
fn a_user_definition_wins_a_tie_with_a_path_executable() -> io::Result<()> {
    let directory = tempfile::tempdir()?;
    let executable = directory.path().join("gtix");
    std::fs::write(&executable, "#!/bin/sh\n")?;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))?;
    let path = directory.path().display().to_string();

    let env = Env::new();
    refresh_path_cache_blocking(Some(&path), &env.cwd());
    env.register_alias("gtiy", "git status");

    // `gtii` is one edit from both the alias and the executable on PATH.
    assert_eq!(
        get_suggested_command("gtii", &env, Some(&path)),
        Some("gtiy".to_string())
    );
    Ok(())
}

#[test]
fn a_shorter_name_decides_a_same_distance_tie() {
    let env = Env::new();
    env.register_builtin("abc", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    env.register_builtin("abce", std::sync::Arc::new(|_, _, _, _, _| Ok(())));

    // `abcd` is one edit from both; the shorter name wins.
    assert_eq!(
        get_suggested_command("abcd", &env, None),
        Some("abc".to_string())
    );
}
