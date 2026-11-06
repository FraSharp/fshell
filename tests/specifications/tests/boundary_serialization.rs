// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Boundary serialization operators (`@json`, `@yaml`) are bidirectional: a
//! structured value is encoded as plain data in the format, and text is
//! decoded back into the value it denotes. The shell's own tagged value
//! envelope (`{type, value}`) must never leak across the boundary.

use fshell_core::{Expr, Parser, Stmt, Val};
use fshell_engine::{Env, collect_pipeline};

async fn collect(source: &str, env: &Env) -> Vec<Val> {
    let stmts = Parser::new(source)
        .parse_statements()
        .expect("valid native pipeline");
    let Stmt::Expr(expr) = stmts[0].unpack() else {
        unreachable!("pipeline fixture must be an expression")
    };
    let Expr::Pipeline(pipeline) = expr.unpack() else {
        unreachable!("pipeline fixture must parse as a pipeline")
    };
    collect_pipeline(pipeline, env)
        .await
        .expect("typed pipeline collection")
}

fn environment(bindings: &[(&str, Val)]) -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    for (name, value) in bindings {
        env.vars.write().insert((*name).into(), value.clone());
    }
    env
}

fn record(fields: &[(&str, Val)]) -> Val {
    Val::Map(
        fields
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    )
}

fn text(value: &str) -> Val {
    Val::String(value.into())
}

#[tokio::test]
async fn json_encodes_a_record_as_compact_json_and_decodes_it_back_to_the_same_value() {
    let original = record(&[
        ("active", Val::Bool(true)),
        ("count", Val::Int(42)),
        ("name", text("test")),
    ]);
    let env = environment(&[("data", original.clone())]);
    let encoded = collect("$data | @json", &env).await;
    assert_eq!(
        encoded,
        vec![text(r#"{"active":true,"count":42,"name":"test"}"#)]
    );
    env.vars
        .write()
        .insert("encoded".into(), encoded[0].clone());
    assert_eq!(collect("$encoded | @json", &env).await, vec![original]);
}

#[tokio::test]
async fn json_array_text_decodes_into_one_pipeline_item_per_element() {
    let env = environment(&[("document", text(r#"[{"n": 1}, {"n": 2}, {"n": 3}]"#))]);
    assert_eq!(
        collect("$document | @json", &env).await,
        [1, 2, 3].map(|n| record(&[("n", Val::Int(n))])).to_vec()
    );
    assert_eq!(
        collect("$document | @json | filter n > 1 | count", &env).await,
        vec![Val::Int(2)]
    );
}

#[tokio::test]
async fn yaml_encodes_plain_data_without_the_internal_type_envelope() {
    let original = record(&[("a", Val::Int(1))]);
    let env = environment(&[("data", original.clone())]);
    assert_eq!(collect("$data | @yaml", &env).await, vec![text("a: 1\n")]);
    assert_eq!(
        collect("$data | @yaml | @yaml", &env).await,
        vec![original],
        "encoding then decoding is the identity"
    );
}

#[tokio::test]
async fn csv_emits_its_rows_without_a_trailing_line_break_of_their_own() {
    let rows = Val::List(vec![
        record(&[("name", text("a")), ("size", Val::Int(1))]),
        record(&[("name", text("b")), ("size", Val::Int(2))]),
    ]);
    let env = environment(&[("rows", rows)]);
    assert_eq!(
        collect("$rows | @csv", &env).await,
        vec![text("name,size\na,1"), text("b,2")]
    );
}

/// `@text` is the plain-text boundary: a record leaves as one JSON object in
/// field order, a list as one item per line, and a scalar as itself. The
/// internal tagged serde envelope must never appear.
#[tokio::test]
async fn text_renders_records_and_scalars_without_the_internal_envelope() {
    let data = record(&[("b", Val::Int(2)), ("a", text("x"))]);
    let env = environment(&[("data", data)]);
    assert_eq!(
        collect("$data | @text", &env).await,
        vec![text(r#"{"b":2,"a":"x"}"#)]
    );

    let nested = record(&[
        ("map", record(&[("inner", Val::Bool(true))])),
        ("list", Val::List(vec![Val::Int(1), Val::Int(2)])),
    ]);
    let env = environment(&[("nested", nested)]);
    assert_eq!(
        collect("$nested | @text", &env).await,
        vec![text(r#"{"map":{"inner":true},"list":[1,2]}"#)]
    );

    let rows = Val::List(vec![
        record(&[("n", Val::Int(1))]),
        record(&[("n", Val::Int(2))]),
    ]);
    let env = environment(&[("rows", rows)]);
    assert_eq!(
        collect("$rows | @text", &env).await,
        vec![text(r#"{"n":1}"#), text(r#"{"n":2}"#)]
    );

    let env = environment(&[("scalar", text("plain"))]);
    assert_eq!(collect("$scalar | @text", &env).await, vec![text("plain")]);
}
