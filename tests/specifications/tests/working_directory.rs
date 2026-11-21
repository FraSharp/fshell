// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The working directory is the shell's own: `cd` moves what the `Env` calls
//! its directory and `$PWD`, and leaves the hosting process's directory and
//! environment as they were. The visit it records belongs to the shell's
//! configured directory, which this shell takes from the fixture.

use fshell_core::Val;
use fshell_engine::{Env, run_script};
use fshell_test_support::fixture::ShellFixture;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

fn environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env
}

/// `cd` persists every visit on a background thread as a whole-file snapshot, so
/// the file may hold an earlier one: wait for the visits asked about, not merely
/// for the file.
fn wait_for_visits(path: &Path, expected: &[String]) -> io::Result<fshell_builtins::FrecencyDb> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let latest = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<fshell_builtins::FrecencyDb>(&text).ok());
        if let Some(db) = latest
            && expected.iter().all(|visit| db.paths.contains_key(visit))
        {
            return Ok(db);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{} never recorded {expected:?}", path.display()),
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[tokio::test]
async fn cd_moves_the_shells_directory_and_pwd_but_not_the_process() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let _config = fixture.isolate_config_in_process();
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

    let visits = fixture.config().join("frecency.db");
    let mut expected = vec![parent.display().to_string(), child.display().to_string()];
    expected.sort_unstable();
    let recorded = wait_for_visits(&visits, &expected)?;
    let mut recorded: Vec<String> = recorded.paths.into_keys().collect();
    recorded.sort_unstable();
    assert_eq!(
        recorded, expected,
        "the visits belong to the shell's configured directory"
    );
    fixture.close()
}
