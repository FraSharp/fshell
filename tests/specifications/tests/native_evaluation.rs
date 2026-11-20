//! Native parser/evaluator boundary: typed values, errors and control transfers.

use fshell_core::{Expr, Parser, Stmt, Val};
use fshell_engine::eval::{ExprOutcome, eval_expr_flow};
use fshell_engine::{Env, Flow, eval_expr, eval_stmt};

fn expression(source: &str) -> Expr {
    let statements = Parser::new(source)
        .with_source(std::sync::Arc::new(fshell_core::span::SourceFile::eval(
            source,
        )))
        .parse_statements()
        .expect("valid native expression");
    assert_eq!(
        statements.len(),
        1,
        "expression fixture must be a single statement"
    );
    let Stmt::Expr(expr) = statements[0].unpack() else {
        unreachable!("expression fixture parsed as a non-expression")
    };
    expr.clone()
}

#[tokio::test]
async fn arithmetic_preserves_integer_type_and_operator_precedence() {
    let env = Env::for_command();
    assert_eq!(
        eval_expr(&expression("7 + 3 * 4"), &env)
            .await
            .expect("arithmetic"),
        Val::Int(19)
    );
    assert_eq!(
        eval_expr(&expression("(7 + 3) * 4"), &env)
            .await
            .expect("grouped arithmetic"),
        Val::Int(40)
    );
}

#[tokio::test]
async fn signed_addition_matches_integer_arithmetic_for_every_selected_pair() {
    let env = Env::for_command();
    for a in [-997_i64, -1, 0, 1, 991] {
        for b in [-991_i64, -1, 0, 1, 997] {
            let source = format!("{a} + {b}");
            let actual = eval_expr(&expression(&source), &env)
                .await
                .expect("every generated expression must evaluate");
            assert_eq!(actual, Val::Int(a + b), "{source}");
        }
    }
}

#[tokio::test]
async fn zero_division_retains_error_identity_and_source_span() {
    let env = Env::for_command();
    let error = eval_expr(&expression("9 / 0"), &env)
        .await
        .expect_err("division by zero");
    assert_eq!(
        error.code(),
        fshell_core::diagnostic::ErrorCode::DivisionByZero,
        "{error:?}"
    );
    let span = error.labels().first().expect("native source label").range;
    assert!(span.offset() + span.len() <= "9 / 0".len());
}

#[tokio::test]
async fn a_type_mismatch_names_the_operation_and_is_an_engine_failure() {
    let env = Env::for_command();
    let error = eval_expr(&expression("\"hello\" * 5"), &env)
        .await
        .expect_err("a string has no integer multiplication");
    assert_eq!(
        error.code(),
        fshell_core::diagnostic::ErrorCode::TypeError,
        "{error:?}"
    );
    assert_eq!(
        error.class(),
        fshell_core::diagnostic::FailureClass::Engine,
        "{error:?}"
    );
    assert_eq!(
        error.message(),
        "cannot multiply `String` by `Int`",
        "{error:?}"
    );
}

#[tokio::test]
async fn a_missing_record_field_is_an_engine_failure_not_a_silent_null() {
    let env = Env::for_command();
    let error = fshell_engine::run_script(
        "let user = { name: \"Alice\" }\nlet missing = $user.non_existent_key",
        &env,
    )
    .await
    .expect_err("the record has no such field");
    assert_eq!(
        error.code(),
        fshell_core::diagnostic::ErrorCode::NoSuchField,
        "{error:?}"
    );
    assert_eq!(error.class(), fshell_core::diagnostic::FailureClass::Engine);
    assert_eq!(error.message(), "this map has no field `non_existent_key`");
    assert_eq!(error.notes(), ["the map has `name`"]);
}

#[tokio::test]
async fn missing_variable_is_not_an_untyped_generic_error() {
    let env = Env::for_command();
    let error = eval_expr(&expression("$undefined_binding"), &env)
        .await
        .expect_err("undefined binding");
    assert_eq!(
        error.code(),
        fshell_core::diagnostic::ErrorCode::VariableNotFound,
        "{error:?}"
    );
    assert!(error.message().contains("undefined_binding"), "{error:?}");
    assert!(!error.labels().is_empty(), "{error:?}");
}

#[tokio::test]
async fn control_transfer_inside_a_value_if_stays_in_the_success_channel() {
    let env = Env::for_command();
    let expr = expression("if true { return 9 }");
    let outcome = eval_expr_flow(&expr, &env)
        .await
        .expect("return is flow, not error");
    assert!(
        matches!(outcome, ExprOutcome::Return(Val::Int(9), _)),
        "{outcome:?}"
    );
    assert!(
        eval_expr(&expr, &env).await.is_err(),
        "value-only entrypoint must reject a destinationless return"
    );
}

#[tokio::test]
async fn declaration_and_assignment_update_the_same_runtime_binding() {
    let env = Env::for_command();
    let statements = Parser::new("let counter = 4; counter = $counter + 3")
        .parse_statements()
        .expect("binding script");
    assert_eq!(statements.len(), 2);
    for stmt in &statements {
        assert_eq!(
            eval_stmt(stmt, &env, false)
                .await
                .expect("binding statement"),
            Flow::Normal
        );
    }
    assert_eq!(env.vars.read().get("counter"), Some(&Val::Int(7)));
}

/// The expression bound by `let v = <source>`, a value context.
fn bound_value(source: &str) -> Expr {
    let statements = Parser::new(&format!("let v = {source}"))
        .parse_statements()
        .expect("valid declaration");
    let [Stmt::Let { expr, .. }] = statements.iter().map(Stmt::unpack).collect::<Vec<_>>()[..]
    else {
        unreachable!("value fixture must be one declaration")
    };
    expr.clone()
}

#[tokio::test]
async fn ordering_compares_integers_exactly_and_lists_concatenate() {
    let env = Env::for_command();
    for (source, expected) in [
        ("9007199254740993 > 9007199254740992", Val::Bool(true)),
        ("2 <= 2.5", Val::Bool(true)),
        ("\"b\" < \"a\"", Val::Bool(false)),
        (
            "[1, 2] + [3]",
            Val::List(vec![Val::Int(1), Val::Int(2), Val::Int(3)]),
        ),
    ] {
        assert_eq!(
            eval_expr(&bound_value(source), &env).await.expect("value"),
            expected,
            "{source}"
        );
    }
}

#[tokio::test]
async fn compound_append_extends_strings_and_lists_and_starts_unset_names() {
    let env = Env::for_command();
    let script = "let s = \"a\"; s += \"b\"; let l = [1]; l += [2]; n += 3; t += \"x\"";
    for stmt in Parser::new(script).parse_statements().expect("updates") {
        eval_stmt(&stmt, &env, false).await.expect("update");
    }
    let vars = env.vars.read();
    assert_eq!(vars.get("s"), Some(&Val::String("ab".into())));
    assert_eq!(
        vars.get("l"),
        Some(&Val::List(vec![Val::Int(1), Val::Int(2)]))
    );
    assert_eq!(vars.get("n"), Some(&Val::Int(3)));
    assert_eq!(vars.get("t"), Some(&Val::String("x".into())));
}

#[tokio::test]
async fn match_without_a_fitting_arm_is_a_located_non_exhaustive_failure() {
    let env = Env::for_command();
    let source = "match 42 { 99 => { let hit = true } }";
    let statements = Parser::new(source)
        .with_source(std::sync::Arc::new(fshell_core::span::SourceFile::eval(
            source,
        )))
        .parse_statements()
        .expect("match");
    let error = eval_stmt(&statements[0], &env, false)
        .await
        .expect_err("no arm fits");
    assert_eq!(
        error.code(),
        fshell_core::diagnostic::ErrorCode::RuntimeError,
        "{error:?}"
    );
    assert!(!error.labels().is_empty(), "{error:?}");
    assert!(!env.vars.read().contains_key("hit"));
}

/// `$RANDOM` stays in the POSIX range and varies between reads, and two
/// shells draw different sequences.
#[test]
fn random_is_a_fresh_fifteen_bit_value_each_read() {
    use fshell_engine::special_vars::SpecialVars;
    let draw = |vars: &SpecialVars| -> Vec<i64> {
        (0..64)
            .map(|_| match vars.resolve("RANDOM") {
                Some(Val::Int(value)) => value,
                other => unreachable!("RANDOM is an integer, got {other:?}"),
            })
            .collect()
    };
    let first = draw(&SpecialVars::new());
    let second = draw(&SpecialVars::new());
    assert!(
        first.iter().chain(&second).all(|v| (0..=32767).contains(v)),
        "{first:?} {second:?}"
    );
    let mut distinct = first.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert!(
        distinct.len() > 48,
        "64 draws gave {} values",
        distinct.len()
    );
    assert_ne!(first, second, "each shell seeds its own sequence");
}
