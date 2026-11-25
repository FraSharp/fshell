// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::eval::{eval_binop, is_query_stage, matches_pattern, pad_truncate};
use crate::suggestions::distance_within;
use crate::*;
use fshell_core::ast::{BinOp, Expr, QuoteKind, Stmt};
use fshell_core::env_utils::{remove_var, set_var};
use fshell_core::expand_braces;
use fshell_core::{
    FxIndexMap, LiteralPattern, MatchArm, MatchPattern, Param, Parser, Pipeline, PipelineStage,
    ResourceHandle, SerializationFormat, StringPart, TimeUnit, TypeConstraint, Val,
};
use std::sync::atomic::Ordering;
use ustr::ustr;

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "Test fixture preconditions and failure assertions intentionally panic"
)]
mod tests {
    #![allow(clippy::module_inception, clippy::approx_constant)]
    use super::*;

    #[test]
    fn test_pipeline_cancelled_reacts_to_sigint_pending() {
        let env = Env::new();
        assert!(!env.pipeline_cancelled());
        // Ctrl+C must stop an in-process pipeline, not just SIGTERM/QUIT/HUP.
        env.job_control.sigint_pending.store(true, Ordering::SeqCst);
        assert!(env.pipeline_cancelled());
    }

    #[test]
    fn test_hook_event_names_are_normalized() {
        let env = Env::new();
        assert!(crate::register_hook("SIGINT", "h1", &env).is_ok());
        assert!(crate::register_hook("INT", "h2", &env).is_ok());
        // `sigwinch` is dispatched, so it must be registerable.
        assert!(crate::register_hook("sigwinch", "h3", &env).is_ok());
        assert!(crate::register_hook("bogus", "h4", &env).is_err());
        assert_eq!(
            crate::get_hooks("sigint", &env),
            vec!["h1".to_string(), "h2".to_string()]
        );
        assert_eq!(crate::get_hooks("sigwinch", &env), vec!["h3".to_string()]);
    }

    #[tokio::test]
    async fn test_push_scope_chains_to_enclosing_frames() {
        let env = Env::new();
        let fn_env = env.push_scope(crate::Frame::single("p", Val::Int(10)));
        let loop_env = fn_env.push_scope(crate::Frame::single("i", Val::Int(0)));

        let locals = loop_env.local_vars.as_ref().expect("scoped");
        // The loop frame sees the enclosing parameter...
        assert_eq!(locals.get("i"), Some(Val::Int(0)));
        assert_eq!(locals.get("p"), Some(Val::Int(10)));
        // ...and updating it writes through to the parameter frame.
        assert!(locals.update("p", Val::Int(99)));
        assert_eq!(
            fn_env.local_vars.as_ref().unwrap().get("p"),
            Some(Val::Int(99))
        );
    }

    #[tokio::test]
    async fn test_exit_stmt() {
        let env = Env::new();
        let mut p = Parser::new("exit 42");
        let stmts = p.parse_statements().unwrap();
        let result = eval_stmt(&stmts[0], &env, false).await;
        assert!(matches!(result, Ok(Flow::Exit(42))));
    }

    #[tokio::test]
    async fn async_builtin_runs_on_the_engine_runtime() {
        let env = Env::new();
        env.register_async_builtin(
            "async_set",
            |_input, _args, env, _output, _span| async move {
                env.set_shell_var("ASYNC_BUILTIN_RAN", Val::Bool(true));
                Ok(())
            },
        );

        let result = run_script("async_set", &env).await;

        assert!(matches!(result, Ok(Flow::Normal)));
        assert_eq!(
            env.vars.read().get("ASYNC_BUILTIN_RAN").cloned(),
            Some(Val::Bool(true))
        );
    }

    #[test]
    fn logical_cwd_does_not_mutate_process_cwd() {
        let process_cwd = std::env::current_dir().unwrap();
        let logical_cwd = tempfile::tempdir().unwrap();
        let env = Env::new();

        env.set_cwd(logical_cwd.path().to_path_buf());

        assert_eq!(env.cwd(), logical_cwd.path());
        assert_eq!(std::env::current_dir().unwrap(), process_cwd);
        assert_eq!(
            env.resolve_path("relative.txt"),
            logical_cwd.path().join("relative.txt")
        );
    }

    #[test]
    fn resolve_path_expands_home_relative_paths() {
        let env = Env::new();
        let home = env.home_dir();

        assert_eq!(env.resolve_path("~"), home);
        assert_eq!(
            env.resolve_path("~/.ssh/known_hosts"),
            home.join(".ssh/known_hosts")
        );
    }

    #[cfg(unix)]
    #[test]
    fn command_lookup_resolves_relative_path_entries_in_logical_cwd() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let tool = bin.join("logical-tool");
        std::fs::write(&tool, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();

        let normalized = normalize_path_for_cwd("bin", tmp.path());
        assert_eq!(normalized, bin.to_string_lossy());
        assert!(is_external_command_at(
            "logical-tool",
            Some("bin"),
            tmp.path()
        ));
        assert_eq!(
            resolve_cached_command_path_at("logical-tool", Some("bin"), tmp.path()),
            Some(tool.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn command_lookup_treats_empty_path_components_as_logical_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let normalized = normalize_path_for_cwd(":/usr/bin", tmp.path());
        assert_eq!(normalized, format!("{}:/usr/bin", tmp.path().display()));
    }

    #[test]
    fn home_dir_reads_shell_home_without_mutating_process_environment() {
        let env = Env::new();
        env.set_shell_var("HOME", Val::String("/logical/home".to_string()));

        assert_eq!(env.home_dir(), std::path::Path::new("/logical/home"));
    }

    #[test]
    fn suggestions_come_from_each_environment_s_own_commands() {
        let first = Env::new();
        first.register_builtin("cache_only_builtin", Arc::new(|_, _, _, _, _| Ok(())));
        assert_eq!(
            get_suggested_command("cache_only_builti", &first, None),
            Some("cache_only_builtin".to_string())
        );

        let second = Env::new();
        assert_ne!(
            get_suggested_command("cache_only_builti", &second, None),
            Some("cache_only_builtin".to_string())
        );
    }

    /// A pipeline ledger with `stages` command slots.
    fn ledger(stages: usize) -> std::sync::Arc<crate::execution::PipelineOutcomes> {
        let outcomes = crate::execution::PipelineOutcomes::new();
        outcomes.set_stages(stages);
        outcomes
    }

    fn record(outcomes: &crate::execution::PipelineOutcomes, index: usize, status: i64) {
        outcomes.record_status(crate::execution::Slot::Stage(index), status);
    }

    #[test]
    fn finalize_no_failures_keeps_last_exit_code() {
        let outcomes = ledger(1);
        record(&outcomes, 0, 7);
        let outcome = pipeline_finalize(&outcomes, Vec::new(), false);
        assert_eq!(outcome.exit_code, 7);
        assert!(outcome.failure.is_none());
    }

    #[test]
    fn finalize_all_condition_false_yields_exit_1_and_no_hard_error() {
        let failures = vec![
            PipelineFailure::ConditionFalse,
            PipelineFailure::ConditionFalse,
        ];
        let outcome = pipeline_finalize(&ledger(1), failures, false);
        assert_eq!(outcome.exit_code, 1);
        assert!(matches!(
            outcome.failure,
            Some(PipelineFailure::ConditionFalse)
        ));
    }

    #[test]
    fn finalize_condition_false_keeps_the_stage_own_status() {
        // Logical `false` decides control flow; the status is still whatever the
        // stage recorded for itself.
        let outcomes = ledger(1);
        record(&outcomes, 0, 3);
        let outcome = pipeline_finalize(&outcomes, vec![PipelineFailure::ConditionFalse], false);
        assert_eq!(outcome.exit_code, 3);
        assert!(matches!(
            outcome.failure,
            Some(PipelineFailure::ConditionFalse)
        ));
    }

    #[test]
    fn finalize_mixed_takes_last_hard_error_message() {
        let hard_a = EngineError::Generic {
            message: "first failure".to_string(),
            span: None,
        }
        .diagnostic();
        let hard_b = EngineError::Generic {
            message: "last failure".to_string(),
            span: None,
        }
        .diagnostic();
        let failures = vec![
            PipelineFailure::Hard(hard_a),
            PipelineFailure::ConditionFalse,
            PipelineFailure::Hard(hard_b),
        ];
        let outcomes = ledger(1);
        record(&outcomes, 0, 2);
        let outcome = pipeline_finalize(&outcomes, failures, false);
        assert_eq!(outcome.exit_code, 2);
        match outcome.failure {
            Some(PipelineFailure::Hard(diag)) => {
                assert!(diag.message().contains("last failure"));
            }
            other => panic!("expected PipelineFailure::Hard, got {other:?}"),
        }
    }

    #[test]
    fn finalize_pipefail_synthesizes_exit_1_when_last_stage_succeeded() {
        let failures = vec![PipelineFailure::Hard(
            EngineError::Generic {
                message: "boom".to_string(),
                span: None,
            }
            .diagnostic(),
        )];
        let outcomes = ledger(1);
        record(&outcomes, 0, 0);
        let outcome = pipeline_finalize(&outcomes, failures, true);
        assert_eq!(outcome.exit_code, 1);
        assert!(outcome.failure.is_some());
    }

    #[test]
    fn finalize_pipefail_prefers_nonzero_last_exit_code() {
        let failures = vec![PipelineFailure::Hard(
            EngineError::Generic {
                message: "boom".to_string(),
                span: None,
            }
            .diagnostic(),
        )];
        let outcomes = ledger(1);
        record(&outcomes, 0, 5);
        let outcome = pipeline_finalize(&outcomes, failures, true);
        assert_eq!(outcome.exit_code, 5);
    }

    #[test]
    fn invocation_status_is_isolated_until_finished() {
        let env = Env::new();
        env.set_published_exit_code(7);

        let invocation = env.begin_invocation();
        invocation.set_exit_code(42);

        assert_eq!(invocation.exit_code(), 42);
        assert_eq!(env.exit_code(), 7);
        assert_eq!(*env.prompt.last_exit_code.read(), 7);

        env.finish_invocation(&invocation);
        assert_eq!(env.exit_code(), 42);
        assert_eq!(*env.prompt.last_exit_code.read(), 42);
    }

    #[tokio::test]
    async fn test_exit_stmt_bare_exit() {
        let env = Env::new();
        let mut p = Parser::new("exit");
        let stmts = p.parse_statements().unwrap();
        let result = eval_stmt(&stmts[0], &env, false).await;
        assert!(matches!(result, Ok(Flow::Exit(0))));
    }

    #[test]
    fn test_levenshtein_and_command_suggestions() {
        let mut rows = Default::default();
        let mut within = |a: &str, b: &str, limit| {
            distance_within(&a.chars().collect::<Vec<_>>(), b, limit, &mut rows)
        };
        assert_eq!(within("git", "gitt", 2), Some(1));
        assert_eq!(within("ls", "la", 2), Some(1));
        assert_eq!(within("bash", "zsh", 2), Some(2));
        assert_eq!(within("hello", "world", 4), Some(4));
        assert_eq!(within("hello", "world", 3), None);
        assert_eq!(within("ab", "abcdef", 2), None);
        assert_eq!(within("", "ab", 2), Some(2));
        assert_eq!(within("kitten", "sitting", 3), Some(3));
        assert_eq!(within("gti", "git", 2), Some(1));
        assert_eq!(within("sl", "ls", 1), Some(1));
        assert_eq!(within("ca", "abc", 3), Some(3));

        let env = Env::new();
        env.register_builtin("cd", Arc::new(|_, _, _, _, _| Ok(())));
        let suggestion = get_suggested_command("cdd", &env, None);
        assert_eq!(suggestion, Some("cd".to_string()));

        // A swapped pair beats a two-edit builtin, and async builtins count.
        env.register_builtin("zi", Arc::new(|_, _, _, _, _| Ok(())));
        env.register_async_builtin("git", |_, _, _, _, _| async { Ok(()) });
        assert_eq!(
            get_suggested_command("gti", &env, None),
            Some("git".to_string())
        );

        // Test user function suggestion
        {
            let mut fns = env.fns.write();
            fns.insert("my_custom_func".to_string(), Default::default());
        }
        let suggestion_fn = get_suggested_command("my_custom_funcc", &env, None);
        assert_eq!(suggestion_fn, Some("my_custom_func".to_string()));
    }

    #[tokio::test]
    async fn test_cryptographic_trust_profiles() {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        let script_file = tmp.path().join("my_trusted_script.fsh");
        let script_content = "let x = 100\n";
        std::fs::write(&script_file, script_content).unwrap();

        // `printf 'let x = 100\n' | shasum -a 256`
        let hash_hex = "9526bf21e0f59f0cb31e0f2b8fc018c248d315ce212770fb6f2cd84f73fd69c7";

        // Canonical path
        let canonical_path_str = script_file
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();

        // Create trust_profiles.json
        let trust_profiles_content = serde_json::json!({
            "trusted_hashes": {
                canonical_path_str: hash_hex
            }
        });
        let trust_profiles_path = config_dir.join("trust_profiles.json");
        std::fs::write(
            &trust_profiles_path,
            serde_json::to_string(&trust_profiles_content).unwrap(),
        )
        .unwrap();

        // Set config dir env
        let old_config_dir = std::env::var("FSH_CONFIG_DIR").ok();
        set_var("FSH_CONFIG_DIR", &config_dir.to_string_lossy());

        // Test is_script_trusted
        assert!(is_script_trusted(&script_file, script_content));
        // Untrusted file/content should fail
        assert!(!is_script_trusted(&script_file, "different content"));
        assert!(!is_script_trusted("/tmp/other_path.fsh", script_content));

        // A digest recorded by a release that used its own hash function is
        // not SHA-256 of the text, so it no longer vouches for the script.
        let canonical_path_str = script_file
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        std::fs::write(
            &trust_profiles_path,
            serde_json::json!({
                "trusted_hashes": {
                    canonical_path_str: "ec49a413b96e70f69607b8a6ab3a0523879e0c2637cb1f24c9757efdc6a3399b"
                }
            })
            .to_string(),
        )
        .unwrap();
        assert!(!is_script_trusted(&script_file, script_content));

        // Restore env
        if let Some(d) = old_config_dir {
            set_var("FSH_CONFIG_DIR", &d);
        } else {
            remove_var("FSH_CONFIG_DIR");
        }
    }
    #[tokio::test]
    async fn test_eval_expr_binop() {
        let env = Env::new();
        let expr = Expr::BinaryOp {
            op: BinOp::Add,
            lhs: Box::new(Expr::Int(10)),
            rhs: Box::new(Expr::Int(20)),
            span: fshell_core::span::Span::detached(),
        };
        let res = eval_expr(&expr, &env).await.unwrap();
        assert_eq!(res, Val::Int(30));
    }

    #[tokio::test]
    async fn test_eval_statement_let() {
        let env = Env::new();
        let stmt = Stmt::Let {
            name: "y".to_string(),
            ty: None,
            expr: Expr::Int(100),
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        let vars = env.vars.read();
        assert_eq!(vars.get("y"), Some(&Val::Int(100)));
    }
    // eval_binop tests
    #[test]
    fn test_binop_add_int() {
        assert_eq!(
            eval_binop(BinOp::Add, Val::Int(3), Val::Int(7)).unwrap(),
            Val::Int(10)
        );
    }

    #[test]
    fn test_binop_add_float() {
        assert_eq!(
            eval_binop(BinOp::Add, Val::Float(1.5), Val::Float(2.5)).unwrap(),
            Val::Float(4.0)
        );
    }

    #[test]
    fn test_binop_add_string() {
        assert_eq!(
            eval_binop(
                BinOp::Add,
                Val::String("hello ".into()),
                Val::String("world".into())
            )
            .unwrap(),
            Val::String("hello world".into())
        );
    }

    #[test]
    fn test_binop_add_type_error() {
        let err = eval_binop(BinOp::Add, Val::Int(1), Val::Bool(true)).unwrap_err();
        assert_eq!(err.code(), fshell_core::diagnostic::ErrorCode::TypeError);
    }

    #[test]
    fn test_binop_sub_int() {
        assert_eq!(
            eval_binop(BinOp::Sub, Val::Int(10), Val::Int(3)).unwrap(),
            Val::Int(7)
        );
    }

    #[test]
    fn test_binop_sub_float() {
        assert_eq!(
            eval_binop(BinOp::Sub, Val::Float(5.5), Val::Float(1.2)).unwrap(),
            Val::Float(4.3)
        );
    }

    #[test]
    fn test_binop_sub_type_error() {
        assert!(eval_binop(BinOp::Sub, Val::Int(1), Val::String("a".into())).is_err());
    }

    #[test]
    fn test_binop_mul_int() {
        assert_eq!(
            eval_binop(BinOp::Mul, Val::Int(6), Val::Int(7)).unwrap(),
            Val::Int(42)
        );
    }

    #[test]
    fn test_binop_mul_float() {
        assert_eq!(
            eval_binop(BinOp::Mul, Val::Float(2.5), Val::Float(4.0)).unwrap(),
            Val::Float(10.0)
        );
    }

    #[test]
    fn test_binop_mul_type_error() {
        assert!(eval_binop(BinOp::Mul, Val::Int(2), Val::Null).is_err());
    }

    #[test]
    fn test_binop_div_int() {
        assert_eq!(
            eval_binop(BinOp::Div, Val::Int(10), Val::Int(3)).unwrap(),
            Val::Int(3)
        );
    }

    #[test]
    fn test_binop_div_float() {
        assert_eq!(
            eval_binop(BinOp::Div, Val::Float(7.0), Val::Float(2.0)).unwrap(),
            Val::Float(3.5)
        );
    }

    #[test]
    fn test_binop_div_int_by_zero() {
        let err = eval_binop(BinOp::Div, Val::Int(5), Val::Int(0)).unwrap_err();
        assert_eq!(
            err.code(),
            fshell_core::diagnostic::ErrorCode::DivisionByZero
        );
    }

    #[test]
    fn test_binop_div_float_by_zero() {
        let err = eval_binop(BinOp::Div, Val::Float(5.0), Val::Float(0.0)).unwrap_err();
        assert_eq!(
            err.code(),
            fshell_core::diagnostic::ErrorCode::DivisionByZero
        );
    }

    #[test]
    fn test_binop_div_type_error() {
        assert!(eval_binop(BinOp::Div, Val::Int(1), Val::Bool(false)).is_err());
    }

    #[test]
    fn test_binop_eq_true() {
        assert_eq!(
            eval_binop(BinOp::Eq, Val::Int(42), Val::Int(42)).unwrap(),
            Val::Bool(true)
        );
    }

    #[test]
    fn test_binop_eq_false() {
        assert_eq!(
            eval_binop(BinOp::Eq, Val::Int(1), Val::Int(2)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_eq_promotes_int_and_float() {
        assert_eq!(
            eval_binop(BinOp::Eq, Val::Int(1), Val::Float(1.0)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Neq, Val::Int(1), Val::Float(1.0)).unwrap(),
            Val::Bool(false)
        );
        assert_eq!(
            eval_binop(BinOp::Eq, Val::Float(1.5), Val::Int(2)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_eq_cross_type() {
        assert_eq!(
            eval_binop(BinOp::Eq, Val::Int(1), Val::Bool(true)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_neq_true() {
        assert_eq!(
            eval_binop(BinOp::Neq, Val::Int(1), Val::Int(2)).unwrap(),
            Val::Bool(true)
        );
    }

    #[test]
    fn test_binop_neq_false() {
        assert_eq!(
            eval_binop(BinOp::Neq, Val::Int(42), Val::Int(42)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_lt_int() {
        assert_eq!(
            eval_binop(BinOp::Lt, Val::Int(3), Val::Int(7)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Lt, Val::Int(7), Val::Int(3)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_lt_float() {
        assert_eq!(
            eval_binop(BinOp::Lt, Val::Float(1.5), Val::Float(2.5)).unwrap(),
            Val::Bool(true)
        );
    }

    #[test]
    fn test_binop_lt_string() {
        assert_eq!(
            eval_binop(BinOp::Lt, Val::String("a".into()), Val::String("b".into())).unwrap(),
            Val::Bool(true)
        );
    }

    #[test]
    fn test_binop_lte() {
        assert_eq!(
            eval_binop(BinOp::Lte, Val::Int(5), Val::Int(5)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Lte, Val::Int(3), Val::Int(5)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Lte, Val::Int(7), Val::Int(5)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_gt() {
        assert_eq!(
            eval_binop(BinOp::Gt, Val::Int(7), Val::Int(3)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Gt, Val::Int(3), Val::Int(7)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_gte() {
        assert_eq!(
            eval_binop(BinOp::Gte, Val::Int(5), Val::Int(5)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Gte, Val::Int(7), Val::Int(5)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Gte, Val::Int(3), Val::Int(5)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_compare_type_error() {
        let err = eval_binop(BinOp::Lt, Val::Int(1), Val::Bool(true)).unwrap_err();
        assert_eq!(err.code(), fshell_core::diagnostic::ErrorCode::TypeError);
        assert_eq!(
            eval_binop(BinOp::Lte, Val::Float(1.0), Val::Int(2)).unwrap(),
            Val::Bool(true)
        );
        assert!(eval_binop(BinOp::Gt, Val::String("a".into()), Val::Int(1)).is_err());
        assert!(eval_binop(BinOp::Gte, Val::Bool(true), Val::Bool(false)).is_err());
    }

    #[test]
    fn test_binop_and() {
        assert_eq!(
            eval_binop(BinOp::And, Val::Bool(true), Val::Bool(true)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::And, Val::Bool(true), Val::Bool(false)).unwrap(),
            Val::Bool(false)
        );
        assert_eq!(
            eval_binop(BinOp::And, Val::Bool(false), Val::Bool(true)).unwrap(),
            Val::Bool(false)
        );
        assert_eq!(
            eval_binop(BinOp::And, Val::Bool(false), Val::Bool(false)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_or() {
        assert_eq!(
            eval_binop(BinOp::Or, Val::Bool(true), Val::Bool(false)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Or, Val::Bool(true), Val::Bool(true)).unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_binop(BinOp::Or, Val::Bool(false), Val::Bool(false)).unwrap(),
            Val::Bool(false)
        );
    }

    #[test]
    fn test_binop_logical_type_error() {
        let err = eval_binop(BinOp::And, Val::Bool(true), Val::Int(1)).unwrap_err();
        assert_eq!(err.code(), fshell_core::diagnostic::ErrorCode::TypeError);
        let err = eval_binop(BinOp::Or, Val::Int(0), Val::Bool(false)).unwrap_err();
        assert_eq!(err.code(), fshell_core::diagnostic::ErrorCode::TypeError);
    }

    #[test]
    fn test_binop_int_overflow_add() {
        let err = eval_binop(BinOp::Add, Val::Int(i64::MAX), Val::Int(1)).unwrap_err();
        assert_eq!(
            err.code(),
            fshell_core::diagnostic::ErrorCode::NumericOverflow
        );
    }

    #[test]
    fn test_binop_int_overflow_sub() {
        let err = eval_binop(BinOp::Sub, Val::Int(i64::MIN), Val::Int(1)).unwrap_err();
        assert_eq!(
            err.code(),
            fshell_core::diagnostic::ErrorCode::NumericOverflow
        );
    }

    #[test]
    fn test_binop_int_overflow_mul() {
        let err = eval_binop(BinOp::Mul, Val::Int(i64::MAX), Val::Int(2)).unwrap_err();
        assert_eq!(
            err.code(),
            fshell_core::diagnostic::ErrorCode::NumericOverflow
        );
    }

    #[test]
    fn test_binop_int_overflow_div() {
        let err = eval_binop(BinOp::Div, Val::Int(i64::MIN), Val::Int(-1)).unwrap_err();
        assert_eq!(
            err.code(),
            fshell_core::diagnostic::ErrorCode::NumericOverflow
        );
    }
    // matches_pattern tests
    #[test]
    fn test_matches_pattern_wildcard() {
        assert!(matches_pattern(&Val::Null, &MatchPattern::Wildcard));
        assert!(matches_pattern(&Val::Int(42), &MatchPattern::Wildcard));
        assert!(matches_pattern(
            &Val::String("x".into()),
            &MatchPattern::Wildcard
        ));
    }

    #[test]
    fn test_matches_pattern_literal_null() {
        assert!(matches_pattern(
            &Val::Null,
            &MatchPattern::Literal(LiteralPattern::Null)
        ));
        assert!(!matches_pattern(
            &Val::Int(0),
            &MatchPattern::Literal(LiteralPattern::Null)
        ));
    }

    #[test]
    fn test_matches_pattern_literal_bool() {
        assert!(matches_pattern(
            &Val::Bool(true),
            &MatchPattern::Literal(LiteralPattern::Bool(true))
        ));
        assert!(!matches_pattern(
            &Val::Bool(true),
            &MatchPattern::Literal(LiteralPattern::Bool(false))
        ));
        assert!(!matches_pattern(
            &Val::Int(1),
            &MatchPattern::Literal(LiteralPattern::Bool(true))
        ));
    }

    #[test]
    fn test_matches_pattern_literal_int() {
        assert!(matches_pattern(
            &Val::Int(42),
            &MatchPattern::Literal(LiteralPattern::Int(42))
        ));
        assert!(!matches_pattern(
            &Val::Int(42),
            &MatchPattern::Literal(LiteralPattern::Int(0))
        ));
        assert!(!matches_pattern(
            &Val::Float(42.0),
            &MatchPattern::Literal(LiteralPattern::Int(42))
        ));
    }

    #[test]
    fn test_matches_pattern_literal_float() {
        assert!(matches_pattern(
            &Val::Float(3.14),
            &MatchPattern::Literal(LiteralPattern::Float(3.14))
        ));
        assert!(!matches_pattern(
            &Val::Float(3.14),
            &MatchPattern::Literal(LiteralPattern::Float(0.0))
        ));
    }

    #[test]
    fn test_matches_pattern_literal_string() {
        assert!(matches_pattern(
            &Val::String("hello".into()),
            &MatchPattern::Literal(LiteralPattern::String("hello".into()))
        ));
        assert!(!matches_pattern(
            &Val::String("hello".into()),
            &MatchPattern::Literal(LiteralPattern::String("world".into()))
        ));
    }

    #[test]
    fn test_matches_pattern_map_exact() {
        let mut m = indexmap::IndexMap::with_hasher(fxhash::FxBuildHasher::default());
        m.insert(ustr::ustr("a"), Val::Int(1));
        m.insert(ustr::ustr("b"), Val::String("x".into()));
        let val = Val::Map(m);
        assert!(matches_pattern(
            &val,
            &MatchPattern::Map {
                fields: vec![
                    ("a".into(), MatchPattern::Literal(LiteralPattern::Int(1))),
                    (
                        "b".into(),
                        MatchPattern::Literal(LiteralPattern::String("x".into()))
                    ),
                ],
                rest: false,
            }
        ));
    }

    #[test]
    fn test_matches_pattern_map_with_rest() {
        let mut m = indexmap::IndexMap::with_hasher(fxhash::FxBuildHasher::default());
        m.insert(ustr::ustr("a"), Val::Int(1));
        m.insert(ustr::ustr("b"), Val::Int(2));
        let val = Val::Map(m);
        assert!(matches_pattern(
            &val,
            &MatchPattern::Map {
                fields: vec![("a".into(), MatchPattern::Literal(LiteralPattern::Int(1)))],
                rest: true,
            }
        ));
    }

    #[test]
    fn test_matches_pattern_map_extra_field_no_rest() {
        let mut m = indexmap::IndexMap::with_hasher(fxhash::FxBuildHasher::default());
        m.insert(ustr::ustr("a"), Val::Int(1));
        m.insert(ustr::ustr("b"), Val::Int(2));
        let val = Val::Map(m);
        assert!(!matches_pattern(
            &val,
            &MatchPattern::Map {
                fields: vec![("a".into(), MatchPattern::Literal(LiteralPattern::Int(1)))],
                rest: false,
            }
        ));
    }

    #[test]
    fn test_matches_pattern_map_missing_field() {
        let mut m = indexmap::IndexMap::with_hasher(fxhash::FxBuildHasher::default());
        m.insert(ustr::ustr("a"), Val::Int(1));
        let val = Val::Map(m);
        assert!(!matches_pattern(
            &val,
            &MatchPattern::Map {
                fields: vec![("b".into(), MatchPattern::Wildcard)],
                rest: false,
            }
        ));
    }

    #[test]
    fn test_matches_pattern_map_not_map() {
        assert!(!matches_pattern(
            &Val::Int(1),
            &MatchPattern::Map {
                fields: vec![],
                rest: true,
            }
        ));
    }
    // is_query_stage tests
    #[test]
    fn test_is_query_stage_dollar_prefix() {
        let stage = PipelineStage::CommandCall {
            name: "$myvar".into(),
            args: vec![],
            env: vec![],
            span: fshell_core::span::Span::detached(),
        };
        assert!(is_query_stage(&stage, &FxHashMap::default()));
    }

    #[test]
    fn test_is_query_stage_ls_command() {
        let stage = PipelineStage::CommandCall {
            name: "ls".into(),
            args: vec![],
            env: vec![],
            span: fshell_core::span::Span::detached(),
        };
        static QUERY: crate::command::Contract = crate::command::Contract {
            query: true,
            ..crate::command::Contract::NONE
        };
        let contracts = FxHashMap::from_iter([("ls".into(), Some(&QUERY))]);
        assert!(is_query_stage(&stage, &contracts));
    }

    #[test]
    fn test_is_query_stage_registered_builtin() {
        let stage = PipelineStage::CommandCall {
            name: "some_builtin".into(),
            args: vec![],
            env: vec![],
            span: fshell_core::span::Span::detached(),
        };
        let mut registry = FxHashMap::default();
        registry.insert("some_builtin".into(), Some(&crate::command::Contract::NONE));
        assert!(!is_query_stage(&stage, &registry));
    }

    #[test]
    fn test_is_query_stage_unknown_not_query() {
        let stage = PipelineStage::CommandCall {
            name: "unknown_cmd".into(),
            args: vec![],
            env: vec![],
            span: fshell_core::span::Span::detached(),
        };
        assert!(!is_query_stage(&stage, &FxHashMap::default()));
    }

    #[test]
    fn test_is_query_stage_pipeline_operators() {
        assert!(is_query_stage(
            &PipelineStage::Filter {
                condition: Expr::Null
            },
            &FxHashMap::default()
        ));
        assert!(is_query_stage(
            &PipelineStage::Map {
                projections: vec![]
            },
            &FxHashMap::default()
        ));
        assert!(is_query_stage(
            &PipelineStage::Sort {
                column: "x".into(),
                descending: false,
                span: fshell_core::span::Span::detached(),
            },
            &FxHashMap::default()
        ));
        assert!(is_query_stage(&PipelineStage::Count, &FxHashMap::default()));
        assert!(is_query_stage(
            &PipelineStage::Limit { amount: Expr::Null },
            &FxHashMap::default()
        ));
        assert!(is_query_stage(
            &PipelineStage::BoundaryOperator {
                format: SerializationFormat::Json
            },
            &FxHashMap::default()
        ));
    }
    // eval_expr tests
    #[tokio::test]
    async fn test_eval_expr_null() {
        let env = Env::new();
        assert_eq!(eval_expr(&Expr::Null, &env).await.unwrap(), Val::Null);
    }

    #[tokio::test]
    async fn test_eval_expr_bool() {
        let env = Env::new();
        assert_eq!(
            eval_expr(&Expr::Bool(true), &env).await.unwrap(),
            Val::Bool(true)
        );
        assert_eq!(
            eval_expr(&Expr::Bool(false), &env).await.unwrap(),
            Val::Bool(false)
        );
    }

    #[tokio::test]
    async fn test_eval_expr_int() {
        let env = Env::new();
        assert_eq!(eval_expr(&Expr::Int(42), &env).await.unwrap(), Val::Int(42));
        assert_eq!(eval_expr(&Expr::Int(-5), &env).await.unwrap(), Val::Int(-5));
    }

    #[tokio::test]
    async fn test_eval_expr_float() {
        let env = Env::new();
        assert_eq!(
            eval_expr(&Expr::Float(3.14), &env).await.unwrap(),
            Val::Float(3.14)
        );
    }

    #[tokio::test]
    async fn test_eval_expr_ident_resolved() {
        let env = Env::new();
        env.vars.write().insert("myvar".into(), Val::Int(99));
        assert_eq!(
            eval_expr(&Expr::Ident("myvar".into()), &env).await.unwrap(),
            Val::Int(99)
        );
    }

    #[tokio::test]
    async fn test_eval_expr_ident_unresolved() {
        let env = Env::new();
        assert_eq!(
            eval_expr(&Expr::Ident("foobar".into()), &env)
                .await
                .unwrap(),
            Val::String("foobar".into())
        );
    }

    #[tokio::test]
    async fn test_eval_expr_string_literal() {
        let env = Env::new();
        assert_eq!(
            eval_expr(
                &Expr::String(vec![StringPart::unquoted("hello world")]),
                &env
            )
            .await
            .unwrap(),
            Val::String("hello world".into())
        );
    }

    #[tokio::test]
    async fn test_eval_expr_string_interpolation() {
        let env = Env::new();
        env.vars
            .write()
            .insert("name".into(), Val::String("Alice".into()));
        let expr = Expr::String(vec![
            StringPart::unquoted("Hello, "),
            StringPart::Expr {
                expr: Box::new(Expr::Ident("name".into())),
                quote: QuoteKind::Unquoted,
            },
            StringPart::unquoted("!"),
        ]);
        assert_eq!(
            eval_expr(&expr, &env).await.unwrap(),
            Val::String("Hello, Alice!".into())
        );
    }

    #[tokio::test]
    async fn test_eval_expr_string_interpolation_non_string() {
        let env = Env::new();
        env.vars.write().insert("val".into(), Val::Int(42));
        let expr = Expr::String(vec![
            StringPart::unquoted("value="),
            StringPart::Expr {
                expr: Box::new(Expr::Variable("val".into())),
                quote: QuoteKind::Unquoted,
            },
        ]);
        assert_eq!(
            eval_expr(&expr, &env).await.unwrap(),
            Val::String("value=42".into())
        );
    }

    #[tokio::test]
    async fn test_eval_expr_list() {
        let env = Env::new();
        let expr = Expr::List(vec![Expr::Int(1), Expr::Int(2), Expr::Int(3)]);
        assert_eq!(
            eval_expr(&expr, &env).await.unwrap(),
            Val::List(vec![Val::Int(1), Val::Int(2), Val::Int(3)])
        );
    }

    #[tokio::test]
    async fn test_eval_expr_not_negates_bool() {
        let env = Env::new();
        assert_eq!(
            eval_expr(&Expr::Not(Box::new(Expr::Bool(true))), &env)
                .await
                .unwrap(),
            Val::Bool(false)
        );
        assert_eq!(
            eval_expr(&Expr::Not(Box::new(Expr::Bool(false))), &env)
                .await
                .unwrap(),
            Val::Bool(true)
        );
    }

    #[tokio::test]
    async fn test_eval_expr_double_not() {
        let env = Env::new();
        assert_eq!(
            eval_expr(
                &Expr::Not(Box::new(Expr::Not(Box::new(Expr::Bool(true))))),
                &env
            )
            .await
            .unwrap(),
            Val::Bool(true)
        );
    }

    #[tokio::test]
    async fn test_eval_expr_not_type_error() {
        let env = Env::new();
        let result = eval_expr(&Expr::Not(Box::new(Expr::Int(42))), &env).await;
        assert!(result.is_err(), "Expected error for ! on non-bool");
    }

    #[tokio::test]
    async fn test_eval_expr_map() {
        let env = Env::new();
        let expr = Expr::Map(vec![
            ("a".into(), Expr::Int(10)),
            (
                "b".into(),
                Expr::String(vec![StringPart::unquoted("hello")]),
            ),
        ]);
        let val = eval_expr(&expr, &env).await.unwrap();
        match val {
            Val::Map(m) => {
                assert_eq!(m.get(&ustr::ustr("a")), Some(&Val::Int(10)));
                assert_eq!(m.get(&ustr::ustr("b")), Some(&Val::String("hello".into())));
            }
            _ => panic!("Expected Map"),
        }
    }

    #[tokio::test]
    async fn test_eval_expr_variable_found() {
        let env = Env::new();
        env.vars.write().insert("x".into(), Val::Bool(true));
        assert_eq!(
            eval_expr(&Expr::Variable("x".into()), &env).await.unwrap(),
            Val::Bool(true)
        );
    }

    #[tokio::test]
    async fn test_eval_expr_variable_not_found() {
        let env = Env::new();
        let err = eval_expr(&Expr::Variable("undefined".into()), &env)
            .await
            .unwrap_err();
        assert_eq!(
            err.code(),
            fshell_core::diagnostic::ErrorCode::VariableNotFound
        );
    }

    #[tokio::test]
    async fn test_eval_expr_member_access_ok() {
        let env = Env::new();
        let mut m = indexmap::IndexMap::with_hasher(fxhash::FxBuildHasher::default());
        m.insert(ustr::ustr("field"), Val::String("value".into()));
        env.vars.write().insert("obj".into(), Val::Map(m));
        let expr = Expr::MemberAccess {
            expr: Box::new(Expr::Variable("obj".into())),
            member: "field".into(),
        };
        assert_eq!(
            eval_expr(&expr, &env).await.unwrap(),
            Val::String("value".into())
        );
    }

    #[tokio::test]
    async fn test_eval_expr_member_access_not_found() {
        let env = Env::new();
        let m = Val::empty_map();
        env.vars.write().insert("obj".into(), m);
        let expr = Expr::MemberAccess {
            expr: Box::new(Expr::Variable("obj".into())),
            member: "nonexistent".into(),
        };
        let err = eval_expr(&expr, &env).await.unwrap_err();
        assert_eq!(err.code(), fshell_core::diagnostic::ErrorCode::NoSuchField);
        assert_eq!(err.message(), "this map has no field `nonexistent`");
        assert_eq!(err.notes(), ["the map is empty"]);
    }

    #[tokio::test]
    async fn test_eval_expr_member_access_not_map() {
        let env = Env::new();
        env.vars.write().insert("x".into(), Val::Int(42));
        let expr = Expr::MemberAccess {
            expr: Box::new(Expr::Variable("x".into())),
            member: "field".into(),
        };
        let err = eval_expr(&expr, &env).await.unwrap_err();
        assert_eq!(err.code(), fshell_core::diagnostic::ErrorCode::NoSuchField);
        assert_eq!(err.message(), "`Int` has no field `field`");
    }

    #[tokio::test]
    async fn test_eval_expr_pipeline_single_count() {
        let env = Env::new();
        // With no upstream, `count` reads standard input; an empty one counts 0.
        let empty = std::fs::File::open("/dev/null").expect("open /dev/null");
        env.descriptors
            .write()
            .set(0, crate::descriptors::Descriptor::File(Arc::new(empty)));
        let pipeline = Pipeline {
            stages: vec![PipelineStage::Count],
            boundaries: Vec::new(),
        };
        let expr = Expr::Pipeline(pipeline);
        let res = eval_expr(&expr, &env).await.unwrap();
        assert_eq!(res, Val::List(vec![Val::Int(0)]));
    }

    #[tokio::test]
    async fn test_eval_expr_pipeline_dollar_variable() {
        let env = Env::new();
        env.vars.write().insert(
            "items".into(),
            Val::List(vec![Val::Int(1), Val::Int(2), Val::Int(3)]),
        );
        let pipeline = Pipeline {
            stages: vec![PipelineStage::CommandCall {
                name: "$items".into(),
                args: vec![],
                env: vec![],
                span: fshell_core::span::Span::detached(),
            }],
            boundaries: Vec::new(),
        };
        let expr = Expr::Pipeline(pipeline);
        let res = eval_expr(&expr, &env).await.unwrap();
        assert_eq!(res, Val::List(vec![Val::Int(1), Val::Int(2), Val::Int(3)]));
    }

    #[tokio::test]
    async fn test_eval_expr_binary_op_type_error() {
        let env = Env::new();
        let expr = Expr::BinaryOp {
            op: BinOp::Add,
            lhs: Box::new(Expr::Int(1)),
            rhs: Box::new(Expr::Bool(true)),
            span: fshell_core::span::Span::detached(),
        };
        let err = eval_expr(&expr, &env).await.unwrap_err();
        assert_eq!(err.code(), fshell_core::diagnostic::ErrorCode::TypeError);
    }
    // eval_stmt tests
    #[tokio::test]
    async fn test_eval_stmt_fn_def() {
        let env = Env::new();
        let stmt = Stmt::FnDef {
            name: "foo".into(),
            params: vec![Param {
                name: "x".into(),
                constraint: TypeConstraint::Any,
            }],
            ret_type: None,
            body: vec![Stmt::Let {
                name: "result".into(),
                ty: None,
                expr: Expr::Variable("x".into()),
            }],
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        let fns = env.fns.read();
        assert!(fns.contains_key("foo"));
        let crate::FnDef { params, body, .. } = &**fns.get("foo").unwrap();
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].name, "x");
        assert_eq!(body.len(), 1);
    }

    #[tokio::test]
    async fn test_eval_stmt_expr_expression() {
        let env = Env::new();
        let stmt = Stmt::Expr(Expr::Int(42));
        eval_stmt(&stmt, &env, false).await.unwrap();
    }

    #[tokio::test]
    async fn test_eval_stmt_try_no_error() {
        let env = Env::new();
        let stmt = Stmt::TryCatch {
            try_body: vec![Stmt::Let {
                name: "x".into(),
                ty: None,
                expr: Expr::Int(10),
            }],
            catch: Some(fshell_core::CatchClause {
                var: "e".into(),
                status: false,
                body: vec![Stmt::Let {
                    name: "caught".into(),
                    ty: None,
                    expr: Expr::Bool(true),
                }],
            }),
            finally_body: None,
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        let vars = env.vars.read();
        assert_eq!(vars.get("x"), Some(&Val::Int(10)));
        assert!(
            !vars.contains_key("caught"),
            "Catch block should not execute on success"
        );
    }

    #[tokio::test]
    async fn test_eval_stmt_try_with_catch() {
        let env = Env::new();
        let stmt = Stmt::TryCatch {
            try_body: vec![Stmt::Expr(Expr::Variable("nonexistent".into()))],
            catch: Some(fshell_core::CatchClause {
                var: "err".into(),
                status: false,
                body: vec![Stmt::Let {
                    name: "handled".into(),
                    ty: None,
                    expr: Expr::Bool(true),
                }],
            }),
            finally_body: None,
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        let vars = env.vars.read();
        assert_eq!(vars.get("handled"), Some(&Val::Bool(true)));
        if let Some(Val::Map(m)) = vars.get("err") {
            assert_eq!(
                m.get(&ustr("code")),
                Some(&Val::String("FSH-SCOPE-001".into()))
            );
            assert!(
                matches!(m.get(&ustr("message")), Some(Val::String(s)) if s.contains("nonexistent"))
            );
        } else {
            panic!(
                "Expected Val::Map for catch variable, got {:?}",
                vars.get("err")
            );
        }
    }

    #[tokio::test]
    async fn test_eval_stmt_try_catch_binds_var() {
        let env = Env::new();
        let stmt = Stmt::TryCatch {
            try_body: vec![Stmt::Expr(Expr::Variable("bad".into()))],
            catch: Some(fshell_core::CatchClause {
                var: "err_msg".into(),
                status: false,
                body: vec![Stmt::Let {
                    name: "logged".into(),
                    ty: None,
                    expr: Expr::Ident("err_msg".into()),
                }],
            }),
            finally_body: None,
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        let vars = env.vars.read();
        // The binding is scoped to the catch body: the body can read it (via
        // `logged`) but it does not leak into the environment.
        assert!(
            !vars.contains_key("err_msg"),
            "catch binding must not leak into the environment"
        );
        if let Some(Val::Map(m)) = vars.get("logged") {
            assert_eq!(
                m.get(&ustr("code")),
                Some(&Val::String("FSH-SCOPE-001".into()))
            );
            assert!(matches!(m.get(&ustr("message")), Some(Val::String(s)) if s.contains("bad")));
        } else {
            panic!("Expected Val::Map for logged, got {:?}", vars.get("logged"));
        }
    }

    #[tokio::test]
    async fn test_eval_stmt_try_catch_nested() {
        let env = Env::new();
        let stmt = Stmt::TryCatch {
            try_body: vec![
                Stmt::TryCatch {
                    try_body: vec![Stmt::Expr(Expr::Variable("inner_bad".into()))],
                    catch: Some(fshell_core::CatchClause {
                        var: "inner_err".into(),
                        status: false,
                        body: vec![Stmt::Let {
                            name: "inner_handled".into(),
                            ty: None,
                            expr: Expr::Bool(true),
                        }],
                    }),
                    finally_body: None,
                },
                Stmt::Expr(Expr::Variable("outer_bad".into())),
            ],
            catch: Some(fshell_core::CatchClause {
                var: "outer_err".into(),
                status: false,
                body: vec![Stmt::Let {
                    name: "outer_handled".into(),
                    ty: None,
                    expr: Expr::Bool(true),
                }],
            }),
            finally_body: None,
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        let vars = env.vars.read();
        assert_eq!(vars.get("inner_handled"), Some(&Val::Bool(true)));
        assert_eq!(vars.get("outer_handled"), Some(&Val::Bool(true)));
        assert!(!vars.contains_key("inner_err"));
        assert!(!vars.contains_key("outer_err"));
    }

    #[tokio::test]
    async fn test_eval_stmt_with_caps_grants_then_restores() {
        let env = Env::new();
        assert!(!env.caps.caps.read().check_env_read("TEST_VAR"));
        env.vars.write().insert(
            "test_cap".into(),
            Val::Capability(ResourceHandle::ReadEnv("TEST_VAR".into())),
        );
        let stmt = Stmt::WithCaps {
            caps: vec![Expr::Variable("test_cap".into())],
            body: vec![Stmt::Let {
                name: "inside".into(),
                ty: None,
                expr: Expr::Bool(true),
            }],
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        let vars = env.vars.read();
        assert_eq!(vars.get("inside"), Some(&Val::Bool(true)));
        assert!(!env.caps.caps.read().check_env_read("TEST_VAR"));
    }

    #[tokio::test]
    async fn test_eval_stmt_with_caps_error_does_not_leak() {
        let env = Env::new();
        env.vars.write().insert(
            "test_cap".into(),
            Val::Capability(ResourceHandle::ReadEnv("LEAK".into())),
        );
        let stmt = Stmt::WithCaps {
            caps: vec![Expr::Variable("test_cap".into())],
            body: vec![Stmt::Expr(Expr::Variable("undefined".into()))],
        };
        assert!(eval_stmt(&stmt, &env, false).await.is_err());
        assert!(!env.caps.caps.read().check_env_read("LEAK"));
    }

    #[tokio::test]
    async fn test_eval_stmt_reactive_cell_rejects_mutation() {
        let env = Env::new();
        let stmt = Stmt::ReactiveCell {
            name: "bad".into(),
            pipeline: Pipeline {
                stages: vec![PipelineStage::CommandCall {
                    name: "rm".into(),
                    args: vec![],
                    env: vec![],
                    span: fshell_core::span::Span::detached(),
                }],
                boundaries: Vec::new(),
            },
        };
        let err = eval_stmt(&stmt, &env, false).await.unwrap_err();
        assert!(
            err.message().contains("Mutation"),
            "Expected mutation rejection, got: {}",
            err.message()
        );
    }

    #[tokio::test]
    async fn test_eval_stmt_reactive_cell_allows_query() {
        let env = Env::new();
        let stmt = Stmt::ReactiveCell {
            name: "live".into(),
            pipeline: Pipeline {
                stages: vec![PipelineStage::Count],
                boundaries: Vec::new(),
            },
        };
        let res = eval_stmt(&stmt, &env, false).await;
        assert!(
            res.is_ok(),
            "Expected query to be allowed, got: {:?}",
            res.err()
        );
        let cells = env.reactive.cells.read();
        assert!(cells.contains_key("live"));
    }

    #[tokio::test]
    async fn test_eval_stmt_reactive_cell_allowed_in_unsafe() {
        let env = Env::new();
        let stmt = Stmt::Unsafe {
            body: vec![Stmt::ReactiveCell {
                name: "x".into(),
                pipeline: Pipeline {
                    stages: vec![PipelineStage::CommandCall {
                        name: "rm".into(),
                        args: vec![],
                        env: vec![],
                        span: fshell_core::span::Span::detached(),
                    }],
                    boundaries: Vec::new(),
                },
            }],
        };
        // The bare environment has no `rm` to run; what matters is that the
        // declaration is not refused as a mutation.
        let res = eval_stmt(&stmt, &env, false).await;
        assert!(
            res.as_ref().err().is_none_or(
                |error| error.code() != fshell_core::diagnostic::ErrorCode::ImmutableVariable
            ),
            "Expected unsafe to allow mutation, got: {:?}",
            res.as_ref().err()
        );
        let cells = env.reactive.cells.read();
        assert!(cells.contains_key("x"));
    }

    #[tokio::test]
    async fn test_eval_stmt_match_wildcard() {
        let env = Env::new();
        env.vars
            .write()
            .insert("val".into(), Val::String("anything".into()));
        let stmt = Stmt::Match {
            expr: Expr::Variable("val".into()),
            arms: vec![MatchArm {
                pattern: MatchPattern::Wildcard,
                body: vec![Stmt::Let {
                    name: "matched".into(),
                    ty: None,
                    expr: Expr::Bool(true),
                }],
            }],
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        assert_eq!(env.vars.read().get("matched"), Some(&Val::Bool(true)));
    }

    #[tokio::test]
    async fn test_eval_stmt_match_literal_int() {
        let env = Env::new();
        env.vars.write().insert("val".into(), Val::Int(42));
        let stmt = Stmt::Match {
            expr: Expr::Variable("val".into()),
            arms: vec![
                MatchArm {
                    pattern: MatchPattern::Literal(LiteralPattern::Int(0)),
                    body: vec![Stmt::Let {
                        name: "matched".into(),
                        ty: None,
                        expr: Expr::String(vec![StringPart::unquoted("zero")]),
                    }],
                },
                MatchArm {
                    pattern: MatchPattern::Literal(LiteralPattern::Int(42)),
                    body: vec![Stmt::Let {
                        name: "matched".into(),
                        ty: None,
                        expr: Expr::String(vec![StringPart::unquoted("forty-two")]),
                    }],
                },
            ],
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        assert_eq!(
            env.vars.read().get("matched"),
            Some(&Val::String("forty-two".into()))
        );
    }

    #[tokio::test]
    async fn test_eval_stmt_match_literal_string() {
        let env = Env::new();
        env.vars
            .write()
            .insert("val".into(), Val::String("hello".into()));
        let stmt = Stmt::Match {
            expr: Expr::Variable("val".into()),
            arms: vec![MatchArm {
                pattern: MatchPattern::Literal(LiteralPattern::String("hello".into())),
                body: vec![Stmt::Let {
                    name: "found".into(),
                    ty: None,
                    expr: Expr::Bool(true),
                }],
            }],
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        assert_eq!(env.vars.read().get("found"), Some(&Val::Bool(true)));
    }

    #[tokio::test]
    async fn test_eval_stmt_match_map_pattern() {
        let env = Env::new();
        let mut m = indexmap::IndexMap::with_hasher(fxhash::FxBuildHasher::default());
        m.insert(ustr::ustr("key"), Val::Int(42));
        env.vars.write().insert("obj".into(), Val::Map(m));
        let stmt = Stmt::Match {
            expr: Expr::Variable("obj".into()),
            arms: vec![MatchArm {
                pattern: MatchPattern::Map {
                    fields: vec![("key".into(), MatchPattern::Literal(LiteralPattern::Int(42)))],
                    rest: true,
                },
                body: vec![Stmt::Let {
                    name: "matched".into(),
                    ty: None,
                    expr: Expr::Bool(true),
                }],
            }],
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        assert_eq!(env.vars.read().get("matched"), Some(&Val::Bool(true)));
    }

    #[tokio::test]
    async fn test_eval_stmt_match_binds_identifier() {
        let env = Env::new();
        let mut m = indexmap::IndexMap::with_hasher(fxhash::FxBuildHasher::default());
        m.insert(ustr::ustr("status"), Val::Int(200));
        m.insert(ustr::ustr("data"), Val::String("payload".into()));
        env.vars.write().insert("resp".into(), Val::Map(m));

        // match resp { { status: 200, data: d, .. } => { let got = d } }
        let stmt = Stmt::Match {
            expr: Expr::Variable("resp".into()),
            arms: vec![MatchArm {
                pattern: MatchPattern::Map {
                    fields: vec![
                        (
                            "status".into(),
                            MatchPattern::Literal(LiteralPattern::Int(200)),
                        ),
                        ("data".into(), MatchPattern::Bind("d".into())),
                    ],
                    rest: true,
                },
                body: vec![Stmt::Let {
                    name: "got".into(),
                    ty: None,
                    expr: Expr::Ident("d".into()),
                }],
            }],
        };
        eval_stmt(&stmt, &env, false).await.unwrap();
        assert_eq!(
            env.vars.read().get("got"),
            Some(&Val::String("payload".into()))
        );
    }

    #[tokio::test]
    async fn test_eval_stmt_match_no_match() {
        let env = Env::new();
        env.vars.write().insert("val".into(), Val::Int(99));
        let stmt = Stmt::Match {
            expr: Expr::Variable("val".into()),
            arms: vec![MatchArm {
                pattern: MatchPattern::Literal(LiteralPattern::Int(0)),
                body: vec![Stmt::Let {
                    name: "matched".into(),
                    ty: None,
                    expr: Expr::Bool(true),
                }],
            }],
        };
        let err = eval_stmt(&stmt, &env, false).await.unwrap_err();
        assert_eq!(err.code(), fshell_core::diagnostic::ErrorCode::RuntimeError);
    }

    #[tokio::test]
    async fn test_eval_stmt_unsafe_no_context_propagation_to_try() {
        let env = Env::new();
        let stmt = Stmt::Unsafe {
            body: vec![Stmt::TryCatch {
                try_body: vec![Stmt::ReactiveCell {
                    name: "leaked".into(),
                    pipeline: Pipeline {
                        stages: vec![PipelineStage::CommandCall {
                            name: "write".into(),
                            args: vec![],
                            env: vec![],
                            span: fshell_core::span::Span::detached(),
                        }],
                        boundaries: Vec::new(),
                    },
                }],
                catch: Some(fshell_core::CatchClause {
                    var: "e".into(),
                    status: false,
                    body: vec![Stmt::Let {
                        name: "caught".into(),
                        ty: None,
                        expr: Expr::Bool(true),
                    }],
                }),
                finally_body: None,
            }],
        };
        let res = eval_stmt(&stmt, &env, false).await;
        assert!(res.is_ok(), "Unsafe+Try should be ok: {:?}", res.err());
        let vars = env.vars.read();
        assert_eq!(vars.get("caught"), Some(&Val::Bool(true)));
        assert!(!vars.contains_key("leaked"));
    }

    #[test]
    fn test_native_glob_and_brace_expansion() {
        // 1. Brace expansion list
        let res = expand_braces("file.{rs,md}");
        assert_eq!(res, vec!["file.rs", "file.md"]);

        // 2. Brace expansion range
        let res = expand_braces("{1..3}");
        assert_eq!(res, vec!["1", "2", "3"]);

        // 3. Zero-padded numeric range
        let res = expand_braces("{01..03}");
        assert_eq!(res, vec!["01", "02", "03"]);

        // 4. Nested brace expansion
        let res = expand_braces("{a,b}/{1,2}");
        assert_eq!(res, vec!["a/1", "a/2", "b/1", "b/2"]);
    }

    #[tokio::test]
    async fn test_eval_stmt_every() {
        let env = Env::new();
        let stmt = Stmt::Every {
            duration: 1,
            unit: TimeUnit::Second,
            body: vec![
                Stmt::Let {
                    name: "triggered".into(),
                    ty: None,
                    expr: Expr::Bool(true),
                },
                Stmt::Expr(Expr::Null),
            ],
        };

        let trigger_flag = env.job_control.sigint_pending.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            trigger_flag.store(true, Ordering::SeqCst);
        });

        let res = eval_stmt(&stmt, &env, false).await;
        assert_eq!(res.expect("interrupt is flow"), Flow::Interrupted);
        assert_eq!(env.exit_code(), 130);
        assert_eq!(env.vars.read().get("triggered"), Some(&Val::Bool(true)));
    }

    #[tokio::test]
    async fn test_eval_stmt_reactive_cell_every() {
        let env = Env::new();
        let stmt = Stmt::ReactiveCellEvery {
            name: "live_time".into(),
            duration: 1,
            unit: TimeUnit::Second,
            body: vec![Stmt::Expr(Expr::Int(100))],
        };

        eval_stmt(&stmt, &env, false).await.unwrap();

        let rx = {
            let cells = env.reactive.cells.read();
            assert!(cells.contains_key("live_time"));
            cells.get("live_time").unwrap().clone()
        };

        let rx_clone = rx.clone();
        tokio::time::timeout(std::time::Duration::from_millis(1500), async move {
            while rx_clone.borrow().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("Timeout waiting for reactive cell every update");

        let val: Arc<Vec<Val>> = rx.borrow().clone();
        assert_eq!(val.as_ref(), &vec![Val::Int(100)]);
    }

    /// Register the process-global POSIX handler exactly once.
    ///
    /// `register_posix_handler` writes a process-wide static, so a test that
    /// needs it must not depend on another test having run first.
    fn ensure_posix_test_handler() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            crate::register_posix_handler(
                |source: std::sync::Arc<fshell_core::span::SourceFile>,
                 _args: Vec<String>,
                 env: crate::Env,
                 _capture: bool| async move {
                    for line in source.source_text().lines() {
                        let line = line.trim();
                        if line.starts_with("FOO=") {
                            env.vars
                                .write()
                                .insert("FOO".to_string(), Val::String("bar".into()));
                        } else if line.starts_with("export BAZ=") {
                            env.vars
                                .write()
                                .insert("BAZ".to_string(), Val::String("qux".into()));
                        } else if line.starts_with("alias ll=") {
                            env.register_alias("ll", "ls -la");
                        } else if line.starts_with("VIRTUAL_ENV=") {
                            env.vars
                                .write()
                                .insert("VIRTUAL_ENV".to_string(), Val::String("/opt/venv".into()));
                        } else if line.starts_with("export PATH=") {
                            env.vars.write().insert(
                                "PATH".to_string(),
                                Val::String("/opt/venv/bin:/usr/bin".into()),
                            );
                        }
                    }
                    Ok((0, None))
                },
            );
        });
    }

    #[tokio::test]
    async fn test_eval_stmt_source_bash() {
        ensure_posix_test_handler();
        let env = Env::new();
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_script.sh");

        std::fs::write(
            &file_path,
            b"# test script\nFOO=bar\nexport BAZ=\"qux\"\nalias ll='ls -la'\n",
        )
        .unwrap();

        let stmt = Stmt::Source {
            path: Expr::String(vec![StringPart::unquoted(
                file_path.to_string_lossy().to_string(),
            )]),
            bash: true,
        };

        eval_stmt(&stmt, &env, false).await.unwrap();

        let vars = env.vars.read();
        assert_eq!(vars.get("FOO"), Some(&Val::String("bar".into())));
        assert_eq!(vars.get("BAZ"), Some(&Val::String("qux".into())));
        assert_eq!(env.get_alias("ll"), Some("ls -la".to_string()));

        remove_var("FOO");
        remove_var("BAZ");
        env.remove_alias("ll");
    }

    #[tokio::test]
    async fn test_eval_stmt_source_autodetects_bash() {
        ensure_posix_test_handler();
        // Plain `source` of a bash script (like a venv `activate`) must
        // delegate to the bash shim instead of surfacing a parse error.
        let env = Env::new();
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("activate");
        std::fs::write(
            &file_path,
            b"# venv activate script\nVIRTUAL_ENV=\"/opt/venv\"\nexport VIRTUAL_ENV\nexport PATH=\"/opt/venv/bin:$PATH\"\ndeactivate () {\n    unset VIRTUAL_ENV\n}\n",
        )
        .unwrap();

        let stmt = Stmt::Source {
            path: Expr::String(vec![StringPart::unquoted(
                file_path.to_string_lossy().to_string(),
            )]),
            bash: false,
        };

        eval_stmt(&stmt, &env, false).await.unwrap();

        let vars = env.vars.read();
        assert_eq!(
            vars.get("VIRTUAL_ENV"),
            Some(&Val::String("/opt/venv".into()))
        );
        assert!(
            vars.get("PATH")
                .unwrap()
                .to_text()
                .contains("/opt/venv/bin")
        );

        remove_var("VIRTUAL_ENV");
    }

    #[tokio::test]
    async fn test_eval_stmt_source_invalid_fshell_reports_failing_status() {
        // A malformed sourced file is a failed command, not a reason to abort
        // the caller before its own `||` or `$?` can run.
        let env = Env::new();
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("broken.fsh");
        std::fs::write(&file_path, b"let x = | invalid fshell syntax !!!\n").unwrap();

        let stmt = Stmt::Source {
            path: Expr::String(vec![StringPart::unquoted(
                file_path.to_string_lossy().to_string(),
            )]),
            bash: false,
        };

        assert!(matches!(
            eval_stmt(&stmt, &env, false).await.unwrap(),
            Flow::Normal
        ));
        assert_eq!(env.exit_code(), 1);
    }
    // table / bar format tests
    #[test]
    fn test_render_table_basic() {
        let items = vec![Val::Map({
            let mut m = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            m.insert(ustr("name"), Val::String("foo".into()));
            m.insert(ustr("size"), Val::Int(100));
            m
        })];
        let table = super::render_table(&items, None);
        assert!(table.contains("name"));
        assert!(table.contains("foo"));
        assert!(table.contains("100"));
        assert!(table.starts_with("|"));
    }

    #[test]
    fn test_render_table_empty() {
        assert_eq!(super::render_table(&[], None), "(no results)");
    }

    /// A table is fitted to a terminal only as the statement's own output: a
    /// captured table, or one whose records still feed a later stage, is data
    /// for that consumer and keeps its natural width.
    #[test]
    fn a_table_is_unbounded_outside_the_statement_output() {
        assert_eq!(crate::eval::table_width_bound(&Env::new()), None);

        let mut captured = Env::new();
        captured.is_last_stage = true;
        captured.is_captured = true;
        assert_eq!(crate::eval::table_width_bound(&captured), None);
    }

    #[test]
    fn test_render_table_multiple_rows() {
        let items = vec![
            Val::Map({
                let mut m = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                m.insert(ustr("x"), Val::Int(1));
                m
            }),
            Val::Map({
                let mut m = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                m.insert(ustr("x"), Val::Int(2));
                m
            }),
        ];
        let table = super::render_table(&items, None);
        assert_eq!(table.lines().count(), 4); // header + separator + 2 data rows
    }

    #[test]
    fn test_render_bar_chart_basic() {
        let items = vec![Val::Map({
            let mut m = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            m.insert(ustr("ext"), Val::String("rs".into()));
            m.insert(ustr("count"), Val::Int(42));
            m
        })];
        let chart = super::render_bar_chart(&items);
        assert!(chart.contains("rs"));
        assert!(chart.contains("42"));
    }

    #[test]
    fn test_render_bar_chart_empty() {
        assert_eq!(super::render_bar_chart(&[]), "(no data)");
    }

    #[test]
    fn test_render_bar_chart_no_numeric() {
        let items = vec![Val::Map({
            let mut m = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            m.insert(ustr("name"), Val::String("foo".into()));
            m
        })];
        assert_eq!(super::render_bar_chart(&items), "(no numeric data found)");
    }

    #[test]
    fn test_render_bar_chart_sort_order() {
        let items = vec![
            Val::Map({
                let mut m = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                m.insert(ustr("name"), Val::String("small".into()));
                m.insert(ustr("val"), Val::Int(10));
                m
            }),
            Val::Map({
                let mut m = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                m.insert(ustr("name"), Val::String("big".into()));
                m.insert(ustr("val"), Val::Int(100));
                m
            }),
        ];
        let chart = super::render_bar_chart(&items);
        // big should come before small (descending sort)
        let big_pos = chart.find("big").unwrap();
        let small_pos = chart.find("small").unwrap();
        assert!(big_pos < small_pos, "bars should be sorted descending");
    }

    #[test]
    fn test_pad_or_truncate_short() {
        let result = super::pad_truncate("hello", 10);
        assert_eq!(result, "hello     ");
    }

    #[test]
    fn test_pad_or_truncate_exact() {
        let result = super::pad_truncate("hello", 5);
        assert_eq!(result, "hello");
    }

    #[test]
    fn test_pad_or_truncate_long() {
        let result = super::pad_truncate("hello world", 5);
        assert_eq!(result, "hell…");
    }

    #[test]
    fn test_pad_or_truncate_unicode() {
        // Unicode chars must not be split at byte boundary
        let result = super::pad_truncate("héllo", 3);
        assert_eq!(result, "hé…");
    }

    #[tokio::test]
    async fn test_exit_code_variables_and_shadowing() {
        let env = Env::new();
        // Set last exit code to 42
        env.set_exit_code(42);

        // Check eval_expr resolves status and ?
        assert_eq!(
            eval_expr(&Expr::Variable("status".into()), &env)
                .await
                .unwrap(),
            Val::Int(42)
        );
        assert_eq!(
            eval_expr(&Expr::Variable("?".into()), &env).await.unwrap(),
            Val::Int(42)
        );

        // Check try_eval_sync resolves status and ?
        assert_eq!(
            crate::eval::try_eval_sync(&Expr::Variable("status".into()), &env)
                .unwrap()
                .unwrap(),
            Val::Int(42)
        );
        assert_eq!(
            crate::eval::try_eval_sync(&Expr::Variable("?".into()), &env)
                .unwrap()
                .unwrap(),
            Val::Int(42)
        );

        // Shadow status with local variable
        {
            let env_with_locals = env.push_scope(crate::Frame::single("status", Val::Int(123)));

            // Check both resolve status to 123 (shadowed)
            assert_eq!(
                eval_expr(&Expr::Variable("status".into()), &env_with_locals)
                    .await
                    .unwrap(),
                Val::Int(123)
            );
            assert_eq!(
                crate::eval::try_eval_sync(&Expr::Variable("status".into()), &env_with_locals)
                    .unwrap()
                    .unwrap(),
                Val::Int(123)
            );
        }
    }

    #[tokio::test]
    async fn test_loop_brace_expansion() {
        let env = Env::new();
        let script = "let sum = 0; for i in {1..5} { sum = $sum + $i }";
        let mut parser = fshell_core::Parser::new(script);
        let stmts = parser.parse_statements().unwrap();
        for stmt in &stmts {
            eval_stmt(stmt, &env, false).await.unwrap();
        }
        let vars = env.vars.read();
        assert_eq!(vars.get("sum"), Some(&Val::Int(15)));
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod proptests {
    use super::*;
    use crate::eval::eval_binop;
    use fshell_core::BinOp;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn test_add_does_not_panic(a: i64, b: i64) {
            let _result = eval_binop(BinOp::Add, Val::Int(a), Val::Int(b));
        }

        #[test]
        fn test_sub_does_not_panic(a: i64, b: i64) {
            let _result = eval_binop(BinOp::Sub, Val::Int(a), Val::Int(b));
        }

        #[test]
        fn test_mul_does_not_panic(a: i64, b: i64) {
            let _result = eval_binop(BinOp::Mul, Val::Int(a), Val::Int(b));
        }

        #[test]
        fn test_div_with_zero_returns_err(a: i64) {
            let result = eval_binop(BinOp::Div, Val::Int(a), Val::Int(0));
            assert!(result.is_err());
        }

        #[test]
        fn test_float_add_does_not_panic(a: f64, b: f64) {
            let _result = eval_binop(BinOp::Add, Val::Float(a), Val::Float(b));
        }

        #[test]
        fn test_float_sub_does_not_panic(a: f64, b: f64) {
            let _result = eval_binop(BinOp::Sub, Val::Float(a), Val::Float(b));
        }
    }

    fn hard_failure(message: &str) -> crate::PipelineFailure {
        crate::PipelineFailure::Hard(fshell_core::Diagnostic::for_code(
            fshell_core::diagnostic::ErrorCode::CommandFailed,
            message.to_string(),
        ))
    }

    /// A pipeline ledger with `stages` command slots.
    fn ledger(stages: usize) -> std::sync::Arc<crate::execution::PipelineOutcomes> {
        let outcomes = crate::execution::PipelineOutcomes::new();
        outcomes.set_stages(stages);
        outcomes
    }

    fn record(outcomes: &crate::execution::PipelineOutcomes, index: usize, status: i64) {
        outcomes.record_status(crate::execution::Slot::Stage(index), status);
    }

    #[test]
    fn pipeline_finalize_hard_failure_is_never_zero() {
        // Regression: a hard failure produced through a channel diagnostic (not
        // a recorded status) must not finalize the whole pipeline to exit 0.
        let outcome = crate::pipeline_finalize(&ledger(1), vec![hard_failure("boom")], false);
        assert_ne!(outcome.exit_code, 0);
        assert!(outcome.failure.is_some());
    }

    #[test]
    fn pipeline_finalize_hard_failure_preserves_nonzero_status() {
        let outcomes = ledger(1);
        record(&outcomes, 0, 3);
        let outcome = crate::pipeline_finalize(&outcomes, Vec::new(), false);
        assert_eq!(outcome.exit_code, 3);
    }

    #[test]
    fn pipeline_finalize_success_uses_last_status() {
        let outcomes = ledger(2);
        record(&outcomes, 0, 7);
        record(&outcomes, 1, 0);
        let outcome = crate::pipeline_finalize(&outcomes, Vec::new(), false);
        assert_eq!(outcome.exit_code, 0);
        assert!(outcome.failure.is_none());
    }

    #[test]
    fn pipeline_finalize_condition_false_without_pipefail_is_one() {
        let outcome = crate::pipeline_finalize(
            &ledger(1),
            vec![crate::PipelineFailure::ConditionFalse],
            false,
        );
        assert_eq!(outcome.exit_code, 1);
    }

    #[test]
    fn a_later_silent_stage_keeps_the_pipeline_status() {
        // `nosuchcmd | count`: the missing command is recorded in its own slot,
        // and the last stage's silence is its success, so `$?` is 0.
        let outcomes = ledger(2);
        let reported = fshell_core::Diagnostic::command(
            fshell_core::diagnostic::ErrorCode::CommandNotFound,
            "nosuchcmd",
        )
        .with_status(fshell_core::diagnostic::ExitStatus::new(127));
        outcomes.record_failure(
            crate::execution::Slot::Stage(0),
            crate::PipelineFailure::Reported {
                status: 127,
                diagnostic: reported.clone(),
            },
        );
        let outcome = crate::pipeline_finalize(
            &outcomes,
            vec![crate::PipelineFailure::Reported {
                status: 127,
                diagnostic: reported,
            }],
            false,
        );
        assert_eq!(outcome.exit_code, 0);
    }

    #[test]
    fn a_reported_failure_no_stage_recorded_supplies_the_status() {
        let reported = fshell_core::Diagnostic::command(
            fshell_core::diagnostic::ErrorCode::CommandNotFound,
            "nosuchcmd",
        )
        .with_status(fshell_core::diagnostic::ExitStatus::new(127));
        let outcome = crate::pipeline_finalize(
            &ledger(1),
            vec![crate::PipelineFailure::Reported {
                status: 127,
                diagnostic: reported,
            }],
            false,
        );
        assert_eq!(outcome.exit_code, 127);
    }

    #[test]
    fn pipefail_sees_every_stage_not_just_the_last_writer() {
        // `false | true`: the earlier stage's failure must not be overwritten by
        // the later stage's success. POSIX takes the last stage's status;
        // `pipefail` takes the last stage that failed.
        let outcomes = ledger(2);
        record(&outcomes, 0, 1);
        record(&outcomes, 1, 0);

        let posix = crate::pipeline_finalize(&outcomes, Vec::new(), false);
        assert_eq!(posix.exit_code, 0, "the last command succeeded");
        let with_pipefail = crate::pipeline_finalize(&outcomes, Vec::new(), true);
        assert_eq!(with_pipefail.exit_code, 1, "the earlier stage failed");
    }

    #[test]
    fn a_stage_records_into_its_own_slot() {
        // Recording a stage's status is not committing `$?`, and an `Env` that is
        // not part of a pipeline records nowhere.
        let outcomes = ledger(1);
        let mut env = Env::new();
        env.set_exit_code(5);
        env.attach_stage(outcomes.clone(), crate::execution::Slot::Stage(0));
        env.report_stage_error_code(127);
        assert_eq!(
            outcomes.recorded_status(crate::execution::Slot::Stage(0)),
            Some(127)
        );
        assert_eq!(env.exit_code(), 5, "`$?` must not move");

        let bare = Env::new();
        bare.record_stage_failure(fshell_core::diagnostic::Diagnostic::engine(
            fshell_core::diagnostic::ErrorCode::PipelineError,
            "bare stage failure",
        ));
        assert_eq!(bare.recorded_stage_status(), None);
    }

    #[test]
    fn stage_status_never_moves_the_expanded_status() {
        // `$?` expands to the status of the last *completed* statement, so a
        // pipeline in flight must be invisible to it. This is the bug that made
        // `false; echo "$?"` print 0: the executor cleared the status slot it
        // was still accumulating into before the word expanded.
        let env = Env::new();
        env.set_exit_code(3);

        // A stage records into its pipeline's ledger, never into `$?`.
        let outcomes = ledger(1);
        let mut stage_env = env.clone();
        stage_env.attach_stage(outcomes.clone(), crate::execution::Slot::Stage(0));
        stage_env.record_stage_status(127);
        assert_eq!(env.exit_code(), 3, "a running pipeline must not move `$?`");

        // Finalizing the statement publishes what the pipeline recorded.
        let accumulated = crate::pipeline_finalize(&outcomes, Vec::new(), false).exit_code;
        env.set_exit_code(accumulated);
        assert_eq!(env.exit_code(), 127);
    }

    #[tokio::test]
    async fn reported_utility_errors_keep_their_status() {
        let env = Env::new();
        let diag = fshell_core::Diagnostic::command(
            fshell_core::diagnostic::ErrorCode::IoError,
            "search failed",
        )
        .with_status(fshell_core::diagnostic::ExitStatus::new(2));
        assert_eq!(
            diag.class(),
            fshell_core::diagnostic::FailureClass::Command {
                status: fshell_core::diagnostic::ExitStatus::new(2)
            }
        );
        let failure = crate::classify_diag(&diag, &env).expect("command failure");
        let outcome = crate::pipeline_finalize(&ledger(1), vec![failure], false);
        assert_eq!(outcome.exit_code, 2);
        assert!(matches!(
            outcome.failure,
            Some(crate::PipelineFailure::Reported { .. })
        ));
        assert!(!env.pipeline_cancelled());
    }

    #[tokio::test]
    async fn cancellation_wakes_backpressured_output() {
        let env = Env::new();
        let (tx, _rx) = crate::pipe_channel(1);
        tx.send(crate::PipelinePayload::Data(Arc::new(Val::Int(0))))
            .await
            .unwrap();
        let task = tokio::spawn({
            let env = env.clone();
            async move {
                crate::send_with_backpressure(
                    &env,
                    &tx,
                    crate::PipelinePayload::Data(Arc::new(Val::Int(1))),
                )
                .await
            }
        });
        tokio::task::yield_now().await;
        env.request_pipeline_interrupt();
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
    }
}
