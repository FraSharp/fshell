// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `try --status`, `finally` and interrupts: what a statement yields on every
//! way out, and what a catch may and may not swallow.

use fshell_core::diagnostic::{Diagnostic, ErrorCode, ExitStatus, FailureClass};
use fshell_core::span::SourceFile;
use fshell_core::{Parser, Stmt, Val};
use fshell_engine::{Env, Flow, PipeSender, PipeStream, run_statements};
use std::sync::Arc;
use std::sync::atomic::Ordering;

fn environment() -> Env {
    let env = Env::for_command();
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

fn string(env: &Env, name: &str) -> String {
    match env.vars.read().get(name) {
        Some(Val::String(text)) => text.clone(),
        Some(other) => other.to_text(),
        None => String::new(),
    }
}

fn is_set(env: &Env, name: &str) -> bool {
    env.vars.read().contains_key(name)
}

fn flag(env: &Env, name: &str) -> bool {
    matches!(env.vars.read().get(name), Some(Val::Bool(true)))
}

fn warn_stage(env: &Env) {
    env.register_async_builtin("warn-stage", |_, _, env, _, _| async move {
        env.record_stage_failure(Diagnostic::warning(
            ErrorCode::LintEmptyStage,
            "trailing pipe",
        ));
        Ok(())
    });
}

#[tokio::test]
async fn finally_runs_after_normal_completion() {
    let env = environment();
    let flow = run(
        r#"let log = ""
try { log = "${log}n" } catch |e| { log = "${log}c" } finally { log = "${log}f" }"#,
        &env,
    )
    .await
    .expect("normal completion");
    assert_eq!(flow, Flow::Normal);
    assert_eq!(string(&env, "log"), "nf");
    assert_eq!(env.exit_code(), 0);
}

#[tokio::test]
async fn a_caught_engine_error_runs_the_catch_then_finally() {
    let env = environment();
    let flow = run(
        r#"let log = ""
try { let r = 1 / 0 } catch |e| { log = "{log}:{e.code}" } finally { log = "${log}f" }"#,
        &env,
    )
    .await
    .expect("the catch handles the failure");
    assert_eq!(flow, Flow::Normal);
    assert_eq!(string(&env, "log"), ":FSH-MATH-001f");
    assert_eq!(env.exit_code(), 0);
}

#[tokio::test]
async fn a_catch_binding_carries_the_report_text() {
    let env = environment();
    run(
        r#"let report = ""
try { let r = 1 / 0 } catch |e| { report = e.rendered }"#,
        &env,
    )
    .await
    .expect("the catch handles the failure");
    let report = string(&env, "report");
    assert_eq!(
        report,
        "error[FSH-MATH-001]: division by zero\n  \
         ╭▸ <eval>:2:15\n  \
         │\n\
         2 │ try { let r = 1 / 0 } catch |e| { report = e.rendered }\n  \
         ╰╴              ━━━━━"
    );
}

#[tokio::test]
async fn try_status_catches_a_command_failure_with_its_status() {
    let env = environment();
    let flow = run(
        r#"let caught = ""
try --status { definitely_missing } catch |e| { caught = "{e.code}:{e.status}" }"#,
        &env,
    )
    .await
    .expect("a command failure is caught by --status");
    assert_eq!(flow, Flow::Normal);
    assert_eq!(string(&env, "caught"), "FSH-EXEC-001:127");
    assert_eq!(env.exit_code(), 0);
}

#[tokio::test]
async fn a_default_try_does_not_catch_a_command_failure() {
    let env = environment();
    let flow = run(
        r#"let caught = false
try { definitely_missing } catch |e| { caught = true }
let after = true"#,
        &env,
    )
    .await
    .expect("a reported failure is not an engine error");
    assert_eq!(flow, Flow::Normal);
    assert!(!matches!(
        env.vars.read().get("caught"),
        Some(Val::Bool(true))
    ));
    assert!(is_set(&env, "after"));
    assert_eq!(
        env.get_last_error().expect("recorded failure").code(),
        ErrorCode::CommandNotFound
    );
}

#[tokio::test]
async fn status_catching_leaves_logical_false_and_interrupt_alone() {
    let env = environment();
    let flow = run(
        r#"let caught = false
try --status { false } catch |e| { caught = true }"#,
        &env,
    )
    .await
    .expect("false is flow");
    assert_eq!(flow, Flow::Normal);
    assert!(!matches!(
        env.vars.read().get("caught"),
        Some(Val::Bool(true))
    ));

    env.job_control.sigint_pending.store(true, Ordering::SeqCst);
    let flow = run(
        r#"let caught = false
try --status { for i in [1, 2] { let x = $i } } catch |e| { caught = true } finally { let cleaned = true }"#,
        &env,
    )
    .await
    .expect("interrupt is flow");
    assert_eq!(flow, Flow::Interrupted);
    assert_eq!(env.exit_code(), 130);
    assert!(!matches!(
        env.vars.read().get("caught"),
        Some(Val::Bool(true))
    ));
    assert!(flag(&env, "cleaned"), "finally runs on interrupt");
}

#[tokio::test]
async fn a_control_transfer_in_finally_wins() {
    let env = environment();
    let flow = run(
        r#"let cleaned = false
try { let x = 1 } finally { cleaned = true; exit 7 }"#,
        &env,
    )
    .await
    .expect("exit is flow");
    assert_eq!(flow, Flow::Exit(7));
    assert!(flag(&env, "cleaned"));
}

#[tokio::test]
async fn a_failure_in_finally_becomes_the_cause_of_the_original() {
    let env = environment();
    let error = run(r#"try { let x = 1 / 0 } finally { let y = 2 / 0 }"#, &env)
        .await
        .expect_err("the original failure is the result");
    assert_eq!(error.code(), ErrorCode::DivisionByZero);
    let cause = error.cause().expect("the cleanup failure is the cause");
    assert_eq!(cause.code(), ErrorCode::DivisionByZero);
}

#[tokio::test]
async fn a_failure_in_finally_without_an_original_is_the_result() {
    let env = environment();
    let error = run(r#"try { let x = 1 } finally { let y = 2 / 0 }"#, &env)
        .await
        .expect_err("the cleanup failure is the result");
    assert_eq!(error.code(), ErrorCode::DivisionByZero);
    assert!(error.cause().is_none());
}

#[tokio::test]
async fn errexit_ends_the_shell_through_finally() {
    let env = environment();
    env.options.write().errexit = true;
    let flow = run(
        r#"let cleaned = false
try { definitely_missing } finally { cleaned = true }
let after = true"#,
        &env,
    )
    .await
    .expect("errexit is flow");
    assert_eq!(flow, Flow::Exit(127));
    assert!(flag(&env, "cleaned"), "finally runs on an errexit exit");
    assert!(!is_set(&env, "after"), "the script ends after the try");
}

#[tokio::test]
async fn a_second_interrupt_aborts_cleanup() {
    let env = environment();
    env.register_builtin(
        "raise-interrupt",
        Arc::new(
            |_: Option<PipeStream>, _: Vec<Val>, env: &Env, _: PipeSender, _| {
                env.job_control.sigint_pending.store(true, Ordering::SeqCst);
                Ok(())
            },
        ),
    );
    env.job_control.sigint_pending.store(true, Ordering::SeqCst);
    let flow = run(
        r#"let cleaned = false
try { for i in [1, 2] { let x = $i } } finally { raise-interrupt; cleaned = true; let last = true }"#,
        &env,
    )
    .await
    .expect("interrupt is flow");
    assert_eq!(flow, Flow::Interrupted);
    assert_eq!(env.exit_code(), 130);
    assert!(
        !flag(&env, "cleaned"),
        "the second interrupt stops the cleanup body"
    );
}

#[tokio::test]
async fn a_denied_warning_is_a_command_failure() {
    let env = environment();
    env.set_option(
        "error_policy",
        &Val::Map(
            [(ustr::ustr("FSH-LNT-002"), Val::String("deny".into()))]
                .into_iter()
                .collect(),
        ),
    )
    .expect("a lint code is configurable");
    warn_stage(&env);
    let flow = run("warn-stage", &env)
        .await
        .expect("a denied advisory is still flow");
    assert_eq!(flow, Flow::Normal);
    assert_eq!(env.exit_code(), 1);
    let recorded = env
        .get_last_error()
        .expect("the denied warning is recorded");
    assert_eq!(
        env.classify(&recorded).class,
        FailureClass::Command {
            status: ExitStatus::new(1)
        }
    );
}

#[tokio::test]
async fn an_allowed_warning_records_nothing() {
    let env = environment();
    env.set_option(
        "error_policy",
        &Val::Map(
            [(ustr::ustr("FSH-LNT-002"), Val::String("allow".into()))]
                .into_iter()
                .collect(),
        ),
    )
    .expect("a lint code is configurable");
    warn_stage(&env);
    let flow = run("warn-stage", &env)
        .await
        .expect("an allowed warning is not a failure");
    assert_eq!(flow, Flow::Normal);
    assert_eq!(env.exit_code(), 0);
    assert!(env.get_last_error().is_none());
}

#[tokio::test]
async fn policy_cannot_govern_an_engine_failure() {
    let env = environment();
    let error = env
        .set_option(
            "error_policy",
            &Val::Map(
                [(ustr::ustr("FSH-MATH-001"), Val::String("allow".into()))]
                    .into_iter()
                    .collect(),
            ),
        )
        .expect_err("an engine code is not configurable");
    assert_eq!(error.code(), ErrorCode::ConfigurationError);
    assert!(error.message().contains("FSH-MATH-001"), "{error:?}");
}

#[tokio::test]
async fn handoff_keeps_the_last_diagnostic_and_its_label() {
    let env = environment();
    env.set_option(
        "error_policy",
        &Val::Map(
            [(ustr::ustr("FSH-LNT-002"), Val::String("deny".into()))]
                .into_iter()
                .collect(),
        ),
    )
    .expect("a lint code is configurable");
    let error = run("let x = 1 / 0", &env)
        .await
        .expect_err("the failure is the last error");
    assert_eq!(error.code(), ErrorCode::DivisionByZero);
    let state = fshell_engine::handoff::HandoffState::capture(&env);
    let encoded = serde_json::to_string(&state).expect("handoff serializes");
    let state: fshell_engine::handoff::HandoffState =
        serde_json::from_str(&encoded).expect("handoff reads back");
    let restored = environment();
    *restored.options.write() = state.options;
    restored.restore_last_error(state.last_error.expect("the diagnostic travels"));
    assert_eq!(
        restored
            .classify(&Diagnostic::warning(
                ErrorCode::LintEmptyStage,
                "trailing pipe"
            ))
            .class,
        FailureClass::Command {
            status: ExitStatus::new(1)
        },
        "the policy travels with the handoff"
    );
    let diagnostic = restored.get_last_error().expect("restored diagnostic");
    assert_eq!(diagnostic.code(), ErrorCode::DivisionByZero);
    let label = diagnostic.labels().first().expect("label survives");
    assert_eq!(label.source.name(), "<eval>");
    assert_eq!(label.range, fshell_core::span::SpanRange::new(8, 5));
}

#[tokio::test]
async fn last_error_is_reserved_read_only_and_aliased_by_err() {
    let env = environment();
    for script in ["last_error = 1", "let err = 1"] {
        let error = run(script, &env).await.expect_err(script);
        assert_eq!(error.code(), ErrorCode::ImmutableVariable, "{script}");
    }
    run("try { let r = 1 / 0 } catch |e| { }", &env)
        .await
        .expect("the catch handles the failure");
    let code = |name: &str| {
        let vars = env.vars.read();
        let Val::Map(record) = vars.get(name)? else {
            return None;
        };
        record.get(&ustr::ustr("code")).cloned()
    };
    let expected = Some(Val::String("FSH-MATH-001".into()));
    assert_eq!(code("last_error"), expected.clone());
    assert_eq!(code("err"), expected);
    let rendered = |name: &str| {
        let vars = env.vars.read();
        let Val::Map(record) = vars.get(name)? else {
            return None;
        };
        match record.get(&ustr::ustr("rendered"))? {
            Val::String(text) => Some(text.clone()),
            _ => None,
        }
    };
    let last = rendered("last_error").expect("the record carries its report");
    assert!(
        last.starts_with("error[FSH-MATH-001]: division by zero\n"),
        "{last}"
    );
    assert_eq!(rendered("err"), Some(last));
}
