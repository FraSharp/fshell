// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Capabilities as language values: module members and constructors produce
//! typed tokens, `with caps` extends the grants for its block only, and every
//! enforcement decision lands in the audit log.

use fshell_core::diagnostic::Diagnostic;
use fshell_core::{Parser, ResourceHandle, Val};
use fshell_engine::{EngineError, Env, eval_stmt};

fn strict_environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env.caps.caps.write().strict_mode = true;
    env
}

/// Evaluate `source` statement by statement, stopping at the first failure.
async fn run(source: &str, env: &Env) -> Result<(), Diagnostic> {
    for stmt in Parser::new(source)
        .with_source(std::sync::Arc::new(fshell_core::span::SourceFile::eval(
            source,
        )))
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
    assert_eq!(
        denied.code(),
        fshell_core::diagnostic::ErrorCode::CapabilityDenied,
        "{denied:?}"
    );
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

/// `caps-audit list` numbers the capabilities held, sorted: the number
/// `caps-audit revoke` takes.
#[tokio::test]
async fn caps_audit_lists_the_held_capabilities_by_index() {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    {
        let mut caps = env.caps.caps.write();
        caps.held.clear();
        caps.grant(ResourceHandle::ProcessSpawn);
        caps.grant(ResourceHandle::NetworkAll);
    }
    let listed = |env: &Env| {
        let env = env.clone();
        async move {
            let Val::List(rows) = value("$| caps-audit list |", &env).await else {
                unreachable!("caps-audit list emits records")
            };
            rows.iter()
                .map(|row| {
                    let Val::Map(map) = row else {
                        unreachable!("a listed capability is a record: {row:?}")
                    };
                    (
                        map.get(&ustr::ustr("index")).cloned(),
                        map.get(&ustr::ustr("capability")).map(Val::to_text),
                    )
                })
                .collect::<Vec<_>>()
        }
    };
    let sorted = {
        let mut names = vec![
            ResourceHandle::ProcessSpawn.to_string(),
            ResourceHandle::NetworkAll.to_string(),
        ];
        names.sort();
        names
    };
    assert_eq!(
        listed(&env).await,
        vec![
            (Some(Val::Int(1)), Some(sorted[0].clone())),
            (Some(Val::Int(2)), Some(sorted[1].clone())),
        ]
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
        let error = run(source, &env)
            .await
            .expect_err("a non-capability is a type mismatch");
        assert_eq!(
            error.code(),
            fshell_core::diagnostic::ErrorCode::TypeError,
            "{source}: {error:?}"
        );
        assert!(error.message().contains(found), "{source}: {error:?}");
        assert!(!error.labels().is_empty(), "{source}: {error:?}");
    }
}

/// A registry sealed to what an approved manifest lists, as a script under
/// one runs.
fn sealed_environment(held: Vec<ResourceHandle>) -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    *env.caps.caps.write() = fshell_capabilities::CapsRegistry::sealed(held);
    env
}

#[tokio::test]
async fn a_sealed_session_grants_nothing_beyond_its_manifest() {
    let env = sealed_environment(vec![ResourceHandle::WriteEnv("SPEC_*".into())]);
    run(
        "with caps(\"env.write:SPEC_IN\") { export SPEC_IN=yes }",
        &env,
    )
    .await
    .expect("a grant the manifest covers");
    assert_eq!(exported(&env, "SPEC_IN"), Some(Val::String("yes".into())));
    let error = run("with caps(\"env.write:OTHER\") { export OTHER=no }", &env)
        .await
        .expect_err("the manifest does not include this grant");
    assert_eq!(
        error.code(),
        fshell_core::diagnostic::ErrorCode::CapabilityDenied
    );
    assert!(error.message().contains("with caps"), "{error:?}");
    assert_eq!(exported(&env, "OTHER"), None);
}

#[tokio::test]
async fn a_sealed_session_cannot_leave_strict_mode() {
    let env = sealed_environment(Vec::new());
    let error = run("strict off", &env)
        .await
        .expect_err("strict mode is fixed under a manifest");
    assert_eq!(
        error.code(),
        fshell_core::diagnostic::ErrorCode::CapabilityDenied,
        "{error:?}"
    );
    let caps = env.caps.caps.read();
    assert!(caps.strict_mode && caps.sealed);
}

#[tokio::test]
async fn trust_does_not_extend_a_sealed_session() {
    let env = sealed_environment(Vec::new());
    let denied = fshell_engine::IS_TRUSTED_CONTEXT
        .scope(true, async {
            env.enforce_capability("export", fshell_engine::CapAction::WriteEnv("X".into()))
        })
        .await;
    assert!(matches!(denied, Err(EngineError::CapabilityDenied { .. })));
}

#[test]
fn a_sealed_session_keeps_the_destructive_command_guard() {
    let env = sealed_environment(vec![ResourceHandle::ProcessSpawn]);
    env.options.write().confirm_destructive = false;
    let words = ["-rf", "/"].map(|word| Val::String(word.into()));
    let refused = fshell_bridge::check_destructive_command("rm", &words, &env, None)
        .expect_err("the guard holds without a terminal to confirm at");
    assert_eq!(
        refused.code(),
        fshell_core::diagnostic::ErrorCode::PermissionDenied
    );
}

/// Without a terminal to confirm at, the guard refuses a command that would
/// destroy the system, and lets an ordinary one through. Nothing is run.
#[test]
fn the_destructive_command_guard_refuses_without_a_terminal() {
    let env = Env::for_command();
    assert!(env.options.read().confirm_destructive);
    let words = |words: &[&str]| -> Vec<Val> {
        words
            .iter()
            .map(|word| Val::String((*word).into()))
            .collect()
    };
    for (command, args, reason) in [
        ("rm", &["-rf", "/"][..], "Dangerous operation"),
        ("rm", &["-rf", "/*"][..], "Dangerous operation"),
        (
            "chmod",
            &["-R", "777", "/"][..],
            "recursive permission change",
        ),
        (
            "chmod",
            &["-R", "000", "/System"][..],
            "recursive permission change",
        ),
        (
            "dd",
            &["if=/dev/zero", "of=/dev/sda", "bs=1M", "count=1"][..],
            "raw block device write",
        ),
        ("mkfs", &["/dev/nvme0n1"][..], "disk formatting"),
    ] {
        let refused = fshell_bridge::check_destructive_command(command, &words(args), &env, None)
            .expect_err("a destructive command is refused");
        assert_eq!(
            refused.code(),
            fshell_core::diagnostic::ErrorCode::PermissionDenied,
            "{command} {args:?}"
        );
        assert!(
            refused.message().contains(reason),
            "{command}: {}",
            refused.message()
        );
    }
    assert!(
        fshell_bridge::check_destructive_command("rm", &words(&["notes.txt"]), &env, None).is_ok()
    );
}

/// A profile's network follows its mode: open everywhere but isolated, and
/// the default profile is the default mode's.
#[test]
fn a_sandbox_profile_opens_the_network_unless_isolated() {
    use fshell_core::sandbox::{SandboxMode, SandboxProfile};
    assert!(SandboxProfile::default().allow_network);
    assert_eq!(SandboxProfile::default().mode, SandboxMode::ReadOnlySystem);
    assert!(SandboxProfile::new(SandboxMode::Monitor).allow_network);
    assert!(!SandboxProfile::new(SandboxMode::Isolated).allow_network);
    let custom = SandboxProfile::new(SandboxMode::ReadOnlySystem)
        .allow_write("/tmp/build".into())
        .deny_write("/tmp/build/secrets".into())
        .with_network(false);
    assert_eq!(
        custom.allow_write_paths,
        vec![std::path::PathBuf::from("/tmp/build")]
    );
    assert_eq!(
        custom.deny_write_paths,
        vec![std::path::PathBuf::from("/tmp/build/secrets")]
    );
    assert!(!custom.allow_network);
}

/// Without strict mode an unheld capability is auto-granted, but one the
/// registry denies is refused: the refusal names the action and offers no
/// grant, since the deny list is checked before any grant.
#[test]
fn a_denied_capability_is_reported_with_the_action_it_refused() {
    let env = Env::for_command();
    env.caps.caps.write().deny(ResourceHandle::ProcessSpawn);
    let error = env
        .enforce_capability("ls", fshell_engine::CapAction::ProcessSpawn)
        .expect_err("a denied capability is never auto-granted");
    let diagnostic = error.diagnostic();
    assert_eq!(
        diagnostic.code(),
        fshell_core::diagnostic::ErrorCode::CapabilityDenied,
        "{diagnostic:?}"
    );
    assert_eq!(
        diagnostic.message(),
        "capability denied: ls may not start processes: the session's deny list includes it"
    );
    assert_eq!(diagnostic.help(), None);
}

/// Strict mode reaches the deny list before any grant path, so the refusal is
/// the deny list's and never offers a grant it would not honour.
#[test]
fn a_strict_session_refuses_a_denied_capability_before_any_grant() {
    let env = strict_environment();
    env.caps.caps.write().deny(ResourceHandle::ProcessSpawn);
    let diagnostic = env
        .enforce_capability("ls", fshell_engine::CapAction::ProcessSpawn)
        .expect_err("a denied capability is refused under --strict")
        .diagnostic();
    assert_eq!(
        diagnostic.message(),
        "capability denied: ls may not start processes: the session's deny list includes it"
    );
    assert_eq!(diagnostic.help(), None);
}

#[tokio::test]
async fn a_constructor_expands_a_named_users_home() {
    let env = strict_environment();
    let Val::List(items) = value("$| fs-read \"~root\" |", &env).await else {
        unreachable!("a constructor yields a list")
    };
    assert!(
        matches!(
            items.as_slice(),
            [Val::Capability(ResourceHandle::ReadDir(path))]
                if path.is_absolute() && path.file_name().is_some_and(|name| name == "root")
        ),
        "{items:?}"
    );
}
