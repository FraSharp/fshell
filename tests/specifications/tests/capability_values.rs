// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Capabilities as language values: module members and constructors produce
//! typed tokens, `with caps` extends the grants for its block only, and every
//! enforcement decision lands in the audit log.

use fshell_core::{Parser, ResourceHandle, Val};
use fshell_engine::{EngineError, Env, eval_stmt};

fn strict_environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env.caps.caps.write().strict_mode = true;
    env
}

/// Evaluate `source` statement by statement, stopping at the first failure.
async fn run(source: &str, env: &Env) -> Result<(), EngineError> {
    for stmt in Parser::new(source)
        .parse_statements()
        .expect("valid script")
    {
        eval_stmt(&stmt, env, false).await?;
    }
    Ok(())
}

/// The value `let v = <source>` binds.
async fn value(source: &str, env: &Env) -> Val {
    run(&format!("let v = {source}"), env)
        .await
        .expect("value declaration");
    env.vars.read().get("v").expect("bound value").clone()
}

fn exported(env: &Env, name: &str) -> Option<Val> {
    let vars = env.vars.read();
    let Some(Val::Map(map)) = vars.get("env") else {
        unreachable!("the environment map is always bound")
    };
    map.iter()
        .find(|(key, _)| key.as_str() == name)
        .map(|(_, value)| value.clone())
}

#[tokio::test]
async fn module_members_are_capability_tokens() {
    let env = Env::for_command();
    assert_eq!(
        value("net.all", &env).await,
        Val::Capability(ResourceHandle::NetworkAll)
    );
    assert_eq!(
        value("process.spawn", &env).await,
        Val::Capability(ResourceHandle::ProcessSpawn)
    );
}

#[tokio::test]
async fn with_caps_grants_for_its_block_only_and_audits_each_decision() {
    let env = strict_environment();
    let held = env.caps.caps.read().held.clone();
    env.vars.write().insert(
        "grant".into(),
        Val::Capability(ResourceHandle::WriteEnv("SPEC_SCOPED".into())),
    );
    run("with caps($grant) { export SPEC_SCOPED=inside }", &env)
        .await
        .expect("granted inside the block");
    assert_eq!(
        exported(&env, "SPEC_SCOPED"),
        Some(Val::String("inside".into()))
    );

    let denied = run("export SPEC_SCOPED=outside", &env)
        .await
        .expect_err("the grant must not outlive its block");
    assert!(denied.to_string().contains("Capability denied"), "{denied}");
    assert_eq!(
        exported(&env, "SPEC_SCOPED"),
        Some(Val::String("inside".into()))
    );
    assert_eq!(env.caps.caps.read().held, held);
    assert_eq!(
        env.caps
            .audit_log
            .lock()
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        [
            "WriteEnv(SPEC_SCOPED) -> GRANTED",
            "WriteEnv(SPEC_SCOPED) -> DENIED"
        ]
    );
}

#[cfg(feature = "sandbox")]
#[tokio::test]
async fn constructors_build_the_tokens_they_name() {
    use std::path::PathBuf;
    let env = strict_environment();
    let tmp = || PathBuf::from("/tmp");
    for (source, expected) in [
        ("fs-read \"/tmp\"", vec![ResourceHandle::ReadDir(tmp())]),
        ("fs-write \"/tmp\"", vec![ResourceHandle::WriteDir(tmp())]),
        (
            "fs-readwrite \"/tmp\"",
            vec![
                ResourceHandle::ReadFile(tmp()),
                ResourceHandle::WriteFile(tmp()),
            ],
        ),
        (
            "net-connect \"example.com\"",
            vec![ResourceHandle::NetworkSocket("example.com".into())],
        ),
        ("net-all", vec![ResourceHandle::NetworkAll]),
        (
            "env-read \"TEST\"",
            vec![ResourceHandle::ReadEnv("TEST".into())],
        ),
        (
            "env-write \"TEST\"",
            vec![ResourceHandle::WriteEnv("TEST".into())],
        ),
        ("process-spawn", vec![ResourceHandle::ProcessSpawn]),
    ] {
        assert_eq!(
            value(&format!("$| {source} |"), &env).await,
            Val::List(expected.into_iter().map(Val::Capability).collect()),
            "{source}"
        );
    }
}

#[cfg(feature = "sandbox")]
#[tokio::test]
async fn a_constructed_grant_admits_a_strict_command_and_caps_audit_reports_it() {
    // Strict mode holds the working directory; a directory outside it needs
    // a grant.
    let env = strict_environment();
    let dir = std::env::temp_dir()
        .canonicalize()
        .expect("temporary directory");
    assert!(!std::env::current_dir().expect("cwd").starts_with(&dir));
    env.vars
        .write()
        .insert("dir".into(), Val::String(dir.to_string_lossy().into()));
    run("ls $dir", &env)
        .await
        .expect_err("strict mode holds no grant for the directory");
    run(
        "let grant = fs-read $dir; with caps($grant) { ls $dir }",
        &env,
    )
    .await
    .expect("the constructed grant admits the listing");
    let Val::List(log) = value("$| caps-audit |", &env).await else {
        unreachable!("caps-audit emits its log as records")
    };
    let log: Vec<String> = log.iter().map(Val::to_text).collect();
    assert!(
        log.iter().any(|line| line.contains("DENIED"))
            && log.iter().any(|line| line.contains("GRANTED")),
        "{log:?}"
    );
}

#[tokio::test]
async fn with_caps_reads_a_text_argument_as_a_capability_tag() {
    let env = strict_environment();
    run(
        "with caps(\"env.write:SPEC_TAGGED\") { export SPEC_TAGGED=inside }",
        &env,
    )
    .await
    .expect("the tag grants the export inside the block");
    assert_eq!(
        exported(&env, "SPEC_TAGGED"),
        Some(Val::String("inside".into()))
    );
    run("export SPEC_TAGGED=outside", &env)
        .await
        .expect_err("the grant must not outlive its block");
    assert_eq!(
        exported(&env, "SPEC_TAGGED"),
        Some(Val::String("inside".into()))
    );
}

#[tokio::test]
async fn with_caps_rejects_an_argument_that_names_no_capability() {
    let env = strict_environment();
    for (source, found) in [
        ("with caps(\"nonsense\") { echo no }", "`nonsense`"),
        ("with caps(3) { echo no }", "Int"),
    ] {
        match run(source, &env).await {
            Err(EngineError::TypeMismatch {
                found: actual,
                span: Some(_),
                ..
            }) => assert_eq!(actual, found, "{source}"),
            other => unreachable!("{source}: expected a type mismatch, got {other:?}"),
        }
    }
}
