// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Boundary serialization operators (`@json`, `@yaml`, `@csv`) are bidirectional: a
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
async fn csv_emits_one_document_without_a_trailing_line_break() {
    let rows = Val::List(vec![
        record(&[("name", text("a")), ("size", Val::Int(1))]),
        record(&[("name", text("b")), ("size", Val::Int(2))]),
    ]);
    let env = environment(&[("rows", rows)]);
    assert_eq!(
        collect("$rows | @csv", &env).await,
        vec![text("name,size\na,1\nb,2")]
    );
}

/// A field a later record carries opens its column: the header is every
/// field in first-seen order, and a record without one leaves its cell
/// empty, so no field is dropped.
#[tokio::test]
async fn csv_header_names_every_field_the_records_carry() {
    let rows = Val::List(vec![
        record(&[("a", Val::Int(1))]),
        record(&[("a", Val::Int(2))]),
        record(&[("a", Val::Int(3)), ("b", Val::Int(99))]),
    ]);
    let env = environment(&[("rows", rows)]);
    assert_eq!(
        collect("$rows | @csv", &env).await,
        vec![text("a,b\n1,\n2,\n3,99")]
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

/// One CSV document, however its bytes are chunked, decodes into one record
/// per row, and a quoted field keeps its commas, quotes and line breaks.
#[test]
fn csv_decodes_quoted_fields_split_anywhere_across_chunks() {
    let document = "name,note\r\nada,\"one, \"\"two\"\"\nthree\"\nbob,plain";
    let expected = vec![
        record(&[("name", text("ada")), ("note", text("one, \"two\"\nthree"))]),
        record(&[("name", text("bob")), ("note", text("plain"))]),
    ];
    for split in 0..=document.len() {
        let mut decoder = fshell_engine::csv::Decoder::default();
        let (head, tail) = document.as_bytes().split_at(split);
        let mut records = decoder.bytes(head);
        records.extend(decoder.bytes(tail));
        records.extend(decoder.finish());
        assert_eq!(records, expected, "split at byte {split}");
    }
}

/// Lines that arrive without their line breaks, as `cat` sends them, read as
/// the same document: the header is read once and a blank line is skipped.
#[test]
fn csv_reads_lines_whose_breaks_were_removed_as_one_document() {
    let mut decoder = fshell_engine::csv::Decoder::default();
    let mut records = Vec::new();
    for line in ["n,quote", "x,\"a", "b\"", "", "y,c"] {
        records.extend(decoder.line(line));
    }
    records.extend(decoder.finish());
    assert_eq!(
        records,
        vec![
            record(&[("n", text("x")), ("quote", text("a\nb"))]),
            record(&[("n", text("y")), ("quote", text("c"))]),
        ]
    );
}

/// A short row fills its missing cells with null, and a cell past the last
/// header is kept under its column number rather than dropped.
#[test]
fn csv_keeps_every_cell_of_a_ragged_row() {
    assert_eq!(
        fshell_engine::csv::decode("a,b\n1\n1,2,3\n"),
        vec![
            record(&[("a", Val::Int(1)), ("b", Val::Null)]),
            record(&[("a", Val::Int(1)), ("b", Val::Int(2)), ("_2", Val::Int(3))]),
        ]
    );
}

#[test]
fn csv_cells_are_typed_by_one_rule() {
    use fshell_engine::csv::value;
    assert_eq!(value(" 42 "), Val::Int(42));
    assert_eq!(value("-7"), Val::Int(-7));
    assert_eq!(value("3.5"), Val::Float(3.5));
    assert_eq!(value("1e3"), Val::Float(1000.0));
    assert_eq!(value("TRUE"), Val::Bool(true));
    assert_eq!(value("false"), Val::Bool(false));
    assert_eq!(value(""), Val::Null);
    assert_eq!(value("Null"), Val::Null);
    assert_eq!(value("Nan"), text("Nan"), "a name, not a float");
    assert_eq!(value("inf"), text("inf"));
    assert_eq!(value("1.2.3"), text("1.2.3"));
    assert_eq!(value("abc123"), text("abc123"));
}

/// What `@csv` writes reads back as the records it was given.
#[test]
fn csv_encoding_quotes_what_needs_it_and_decodes_back() {
    let records = [
        record(&[("name", text("a, b")), ("note", text("say \"hi\"\nbye"))]),
        record(&[("name", text("plain")), ("note", Val::Int(3))]),
    ];
    let mut encoder = fshell_engine::csv::Encoder::default();
    for record in &records {
        let Val::Map(map) = record else {
            unreachable!("fixture is a record, got {record:?}")
        };
        encoder.push(map.clone());
    }
    let document = encoder.document();
    assert_eq!(
        document,
        "name,note\n\"a, b\",\"say \"\"hi\"\"\nbye\"\nplain,3"
    );
    assert_eq!(fshell_engine::csv::decode(&document), records);
}

/// A one-column row whose cell is empty is quoted, so it is not read back as
/// a blank line and lost.
#[test]
fn csv_quotes_a_lone_empty_cell() {
    let mut encoder = fshell_engine::csv::Encoder::default();
    let Val::Map(map) = record(&[("n", text(""))]) else {
        unreachable!("row builds a record")
    };
    encoder.push(map);
    let document = encoder.document();
    assert_eq!(document, "n\n\"\"");
    assert_eq!(
        fshell_engine::csv::decode(&document),
        vec![record(&[("n", Val::Null)])]
    );
}

/// Each value names its type, and its plain text is what crosses a boundary:
/// null is empty, a list is one item per line.
#[test]
fn a_value_names_its_type_and_renders_as_plain_text() {
    for (value, type_name, text) in [
        (Val::Int(42), "Int", "42"),
        (Val::Float(3.5), "Float", "3.5"),
        (Val::String("hi".into()), "String", "hi"),
        (Val::Bool(true), "Bool", "true"),
        (Val::Bool(false), "Bool", "false"),
        (Val::List(vec![Val::Int(1), Val::Int(2)]), "List", "1\n2"),
        (Val::List(Vec::new()), "List", ""),
        (Val::Null, "Null", ""),
    ] {
        assert_eq!(value.type_name(), type_name, "{value:?}");
        assert_eq!(value.to_text(), text, "{value:?}");
    }
}
