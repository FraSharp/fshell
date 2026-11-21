// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A reactive cell (`$= name = pipeline`) holds the latest value of a
//! read-only pipeline: a command that changes the system cannot define one
//! outside `unsafe`, a failing recomputation keeps the last value and records
//! the error, and a cell that reads another is recomputed when that one is.

use fshell_core::diagnostic::{Diagnostic, ErrorCode};
use fshell_core::span::SourceFile;
use fshell_core::{Parser, Stmt, Val};
use fshell_engine::{Env, Flow, ReactiveEvent, run_statements};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

fn environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    fshell_bridge::init(&env);
    env
}

fn parse(source: &str) -> Vec<Stmt> {
    Parser::new(source)
        .with_source(Arc::new(SourceFile::eval(source)))
        .parse_statements()
        .expect("valid script")
}

async fn run(source: &str, env: &Env) -> Result<Flow, Diagnostic> {
    run_statements(&parse(source), env, None).await
}

fn cell(env: &Env, name: &str) -> watch::Receiver<Arc<Vec<Val>>> {
    env.reactive
        .cells
        .read()
        .get(name)
        .expect("the cell was declared")
        .clone()
}

fn text(value: &str) -> Val {
    Val::String(value.into())
}

/// Wait for a cell's value to satisfy `condition`, which a cell does in the
/// background after it is declared or triggered.
async fn becomes(
    receiver: &mut watch::Receiver<Arc<Vec<Val>>>,
    condition: impl Fn(&[Val]) -> bool,
) {
    tokio::time::timeout(
        Duration::from_secs(10),
        receiver.wait_for(|values| condition(values)),
    )
    .await
    .expect("the cell reached the expected value in time")
    .expect("the cell is still alive");
}

async fn error_is_recorded(env: &Env, within: Duration) {
    tokio::time::timeout(within, async {
        while env.get_last_error().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the failed recomputation was recorded");
}

#[tokio::test]
async fn a_command_that_changes_the_system_cannot_define_a_cell() {
    let env = environment();
    let error = run("$= x = rm foo", &env)
        .await
        .expect_err("a mutation is refused in a cell");
    assert_eq!(error.code(), ErrorCode::ImmutableVariable);
    assert_eq!(
        error.message(),
        "mutation not allowed: Mutation 'rm' not allowed in reactive cell. Wrap in 'unsafe { ... }' to allow."
    );
    assert!(!env.reactive.cells.read().contains_key("x"));
}

#[tokio::test]
async fn a_query_defines_a_cell() {
    let env = environment();
    run("$= live = ls | filter size > 100", &env)
        .await
        .expect("a query is allowed in a cell");
    cell(&env, "live");
}

#[tokio::test]
async fn unsafe_allows_a_cell_to_change_the_system() {
    let env = environment();
    let directory = tempfile::tempdir().expect("temporary directory");
    let script = format!(
        "unsafe {{ $= x = rm {:?} }}",
        directory.path().join("absent").display().to_string()
    );
    run(&script, &env)
        .await
        .expect("unsafe allows the mutation");
    cell(&env, "x");
}

#[tokio::test]
async fn unsafe_does_not_reach_into_a_try_body() {
    let env = environment();
    run(
        "unsafe { try { $= x = rm foo } catch |e| { let caught = true } }",
        &env,
    )
    .await
    .expect("the catch absorbs the refusal");
    assert_eq!(env.vars.read().get("caught"), Some(&Val::Bool(true)));
    assert!(!env.reactive.cells.read().contains_key("x"));
}

#[tokio::test]
async fn a_cell_reads_as_the_list_its_pipeline_produced() {
    let env = environment();
    run("$= live = echo one", &env).await.expect("declare");
    let mut live = cell(&env, "live");
    becomes(&mut live, |values| values == [text("one")]).await;
    run("let seen = $live", &env).await.expect("read the cell");
    assert_eq!(
        env.vars.read().get("seen"),
        Some(&Val::List(vec![text("one")]))
    );
}

#[tokio::test]
async fn a_failed_recomputation_keeps_the_last_value_and_records_the_error() {
    let env = environment();
    env.set_shell_var("value", text("one"));
    run("$= live = echo $value", &env).await.expect("declare");
    let mut live = cell(&env, "live");
    becomes(&mut live, |values| values == [text("one")]).await;

    env.unset_var("value");
    env.reactive
        .tx
        .send(ReactiveEvent::TriggerCell("live".into()))
        .await
        .expect("the scheduler is running");
    error_is_recorded(&env, Duration::from_secs(2)).await;
    assert_eq!(live.borrow().as_slice(), [text("one")]);
}

#[tokio::test]
async fn a_periodic_cell_keeps_the_last_value_when_a_tick_fails() {
    let env = environment();
    env.set_shell_var("value", text("one"));
    run("$= live = every 1s { echo $value }", &env)
        .await
        .expect("declare");
    let mut live = cell(&env, "live");
    becomes(&mut live, |values| values == [text("one")]).await;

    env.unset_var("value");
    error_is_recorded(&env, Duration::from_secs(3)).await;
    assert_eq!(live.borrow().as_slice(), [text("one")]);
}

#[tokio::test]
async fn a_cell_that_reads_another_follows_it() {
    let env = environment();
    let directory = tempfile::tempdir().expect("temporary directory");
    run(
        &format!("$= files = ls {:?}", directory.path().display().to_string()),
        &env,
    )
    .await
    .expect("declare the source cell");
    run("$= total = $files | count", &env)
        .await
        .expect("declare the dependent cell");
    let mut files = cell(&env, "files");
    let mut total = cell(&env, "total");
    becomes(&mut total, |values| values == [Val::Int(0)]).await;

    std::fs::write(directory.path().join("added.txt"), "hello").expect("add a file");
    env.reactive
        .tx
        .send(ReactiveEvent::TriggerCell("files".into()))
        .await
        .expect("the scheduler is running");
    becomes(&mut files, |values| values.len() == 1).await;
    becomes(&mut total, |values| values == [Val::Int(1)]).await;
}

#[tokio::test]
async fn declaring_a_cell_again_replaces_it() {
    let env = environment();
    run(
        "unsafe { $= live = echo 1 }\nunsafe { $= live = echo 2 }",
        &env,
    )
    .await
    .expect("declare twice");
    let mut live = cell(&env, "live");
    becomes(&mut live, |values| values == [text("2")]).await;
}
