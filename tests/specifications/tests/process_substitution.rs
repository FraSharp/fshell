// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! An input process substitution is a file on disk that holds the command's
//! output for as long as the shell keeps it, and goes away when the shell
//! clears its temporary files.

use fshell_core::Val;
use fshell_engine::{Env, run_script};
use std::path::Path;

#[tokio::test]
async fn an_input_substitution_is_a_file_that_clearing_removes() {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    run_script("let p = <(echo hello)", &env)
        .await
        .expect("process substitution");
    let Some(Val::String(path)) = env.vars.read().get("p").cloned() else {
        unreachable!("the substitution binds the path as text")
    };
    assert_eq!(
        std::fs::read(&path).expect("the file holds the output"),
        b"hello\n"
    );

    env.clear_temp_files();
    assert!(!Path::new(&path).exists());
}
