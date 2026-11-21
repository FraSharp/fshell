// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The working directory is the shell's own: `cd` moves what the `Env` calls
//! its directory and `$PWD`, and leaves the hosting process's directory and
//! environment as they were.

use fshell_core::Val;
use fshell_engine::{Env, run_script};
use fshell_test_support::fixture::ShellFixture;
use std::io;

fn environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env
}

#[tokio::test]
async fn cd_moves_the_shells_directory_and_pwd_but_not_the_process() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_directory("parent/child")?;
    let parent = fixture.workspace().join("parent").canonicalize()?;
    let child = parent.join("child");
    let process_directory = std::env::current_dir()?;
    let process_pwd = std::env::var_os("PWD");

    let env = environment();
    env.set_cwd(child.clone());
    run_script("cd ..", &env).await.expect("cd ..");
    assert_eq!(env.cwd().canonicalize()?, parent);
    assert_eq!(
        env.vars.read().get("PWD"),
        Some(&Val::String(parent.to_string_lossy().into_owned()))
    );

    run_script(&format!("cd \"{}\"", child.display()), &env)
        .await
        .expect("cd to an absolute path");
    assert_eq!(env.cwd().canonicalize()?, child);
    assert_eq!(
        env.vars.read().get("PWD"),
        Some(&Val::String(child.to_string_lossy().into_owned()))
    );

    assert_eq!(std::env::current_dir()?, process_directory);
    assert_eq!(std::env::var_os("PWD"), process_pwd);
    fixture.close()
}
