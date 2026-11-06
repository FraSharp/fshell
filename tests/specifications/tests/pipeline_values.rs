//! Native typed pipelines exercise registered builtin handlers and collection.
//!
//! The intrinsic stages (`filter`, `map`, `sort`, `grep`, `mark`, `hash`,
//! `count`, `limit`) and the record builtins (`head`, `tail`, `uniq`) are
//! judged by the exact typed values a pipeline collects, never by lengths or
//! rendered text: a stage that keeps the right number of the wrong records,
//! or retypes a record into a string, must fail here.

use fshell_core::{Expr, Parser, Stmt, Val};
use fshell_engine::{Env, collect_pipeline};

async fn collect(source: &str, env: &Env) -> Vec<Val> {
    let stmts = Parser::new(source)
        .parse_statements()
        .expect("valid native pipeline");
    assert_eq!(stmts.len(), 1);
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

fn environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env
}

/// Evaluate native statements (declarations) in `env`.
async fn run(source: &str, env: &Env) {
    for stmt in Parser::new(source)
        .parse_statements()
        .expect("valid native statements")
    {
        fshell_engine::eval_stmt(&stmt, env, false)
            .await
            .expect("statement evaluation");
    }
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

fn file(name: &str, size: i64) -> Val {
    record(&[("name", text(name)), ("size", Val::Int(size))])
}

/// Three file records whose sizes straddle every boundary the specs probe.
async fn with_files() -> Env {
    let env = environment();
    run(
        r#"let files = [{name: "file1.txt", size: 50}, {name: "file2.txt", size: 150}, {name: "file3.txt", size: 300}]"#,
        &env,
    )
    .await;
    env
}

#[tokio::test]
async fn sorting_preserves_every_integer_including_duplicates() {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    let input = vec![Val::Int(3), Val::Int(-2), Val::Int(3), Val::Int(0)];
    env.vars
        .write()
        .insert("items".into(), Val::List(input.clone()));
    assert_eq!(
        collect("$items | sort", &env).await,
        vec![Val::Int(-2), Val::Int(0), Val::Int(3), Val::Int(3)]
    );
    assert_eq!(
        env.vars.read().get("items"),
        Some(&Val::List(input)),
        "pipeline must not mutate its input binding"
    );
}

#[tokio::test]
async fn empty_typed_input_has_zero_count_without_a_phantom_record() {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env.vars
        .write()
        .insert("items".into(), Val::List(Vec::new()));
    assert_eq!(collect("$items | count", &env).await, vec![Val::Int(0)]);
    assert_eq!(collect("$items | sort", &env).await, Vec::<Val>::new());
    assert_eq!(
        collect(
            "$items | filter size > 100 | sort name | map name | count",
            &env
        )
        .await,
        vec![Val::Int(0)],
        "an empty source closes every stage without inventing a record"
    );
}

#[tokio::test]
async fn count_without_an_upstream_still_emits_exactly_one_zero() {
    let env = environment();
    assert_eq!(collect("count", &env).await, vec![Val::Int(0)]);
}

#[tokio::test]
async fn limit_is_a_prefix_operation_and_count_observes_only_that_prefix() {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env.vars.write().insert(
        "items".into(),
        Val::List(vec![Val::Int(5), Val::Int(2), Val::Int(9)]),
    );
    assert_eq!(
        collect("$items | limit 2", &env).await,
        vec![Val::Int(5), Val::Int(2)]
    );
    assert_eq!(
        collect("$items | limit 2 | count", &env).await,
        vec![Val::Int(2)]
    );
}

#[tokio::test]
async fn sort_beyond_its_item_limit_fails_without_a_partial_result() {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env.options.write().sort_max_items = 3;
    let declaration = Parser::new("let items = [{n: 4}, {n: 3}, {n: 2}, {n: 1}, {n: 0}]")
        .parse_statements()
        .expect("records");
    fshell_engine::eval_stmt(&declaration[0], &env, false)
        .await
        .expect("declaration");
    let stmts = Parser::new("$items | sort n")
        .parse_statements()
        .expect("valid native pipeline");
    let Stmt::Expr(expr) = stmts[0].unpack() else {
        unreachable!("pipeline fixture must be an expression")
    };
    let Expr::Pipeline(pipeline) = expr.unpack() else {
        unreachable!("pipeline fixture must parse as a pipeline")
    };
    assert_eq!(
        collect_pipeline(pipeline, &env)
            .await
            .expect("a failed stage is a status"),
        Vec::<Val>::new(),
        "a sort past its limit has no correct output, so it emits none"
    );

    env.options.write().sort_max_items = 5;
    let sorted = collect("$items | sort n", &env).await;
    assert_eq!(sorted.len(), 5, "a sort within its limit keeps every item");
}

#[tokio::test]
async fn filter_keeps_exactly_the_records_whose_predicate_holds_in_source_order() {
    let env = with_files().await;
    let (small, medium, large) = (
        file("file1.txt", 50),
        file("file2.txt", 150),
        file("file3.txt", 300),
    );
    for (predicate, expected) in [
        ("size == 150", vec![medium.clone()]),
        ("size >= 150", vec![medium.clone(), large.clone()]),
        ("size > 100", vec![medium.clone(), large.clone()]),
        ("size < 100", vec![small.clone()]),
        (
            r#"name != "file1.txt""#,
            vec![medium.clone(), large.clone()],
        ),
        ("size > 50 and size < 250", vec![medium.clone()]),
        (
            "size < 100 or size > 250",
            vec![small.clone(), large.clone()],
        ),
        ("size > 1000", vec![]),
    ] {
        assert_eq!(
            collect(&format!("$files | filter {predicate}"), &env).await,
            expected,
            "filter {predicate}"
        );
    }
    assert_eq!(
        collect("$files | filter size > 100 | count", &env).await,
        vec![Val::Int(2)]
    );
}

#[tokio::test]
async fn map_projects_named_fields_into_new_records_in_projection_order() {
    let env = with_files().await;
    assert_eq!(
        collect("$files | map name", &env).await,
        ["file1.txt", "file2.txt", "file3.txt"]
            .map(|name| record(&[("name", text(name))]))
            .to_vec()
    );
    let projected = collect("$files | map size, name", &env).await;
    assert_eq!(
        projected,
        vec![
            record(&[("size", Val::Int(50)), ("name", text("file1.txt"))]),
            record(&[("size", Val::Int(150)), ("name", text("file2.txt"))]),
            record(&[("size", Val::Int(300)), ("name", text("file3.txt"))]),
        ]
    );
    let Val::Map(first) = &projected[0] else {
        unreachable!("map emits records")
    };
    assert_eq!(
        first.keys().map(|key| key.as_str()).collect::<Vec<_>>(),
        ["size", "name"],
        "columns follow the projection, not the source record"
    );
}

#[tokio::test]
async fn map_reaches_nested_paths_and_names_computed_columns_by_position() {
    let env = environment();
    run(
        r#"let records = [{pid: 7, cpu: 50.0, meta: {region: "eu"}}]"#,
        &env,
    )
    .await;
    let projected = collect("$records | map pid (cpu / 100.0) meta.region", &env).await;
    assert_eq!(
        projected,
        vec![record(&[
            ("pid", Val::Int(7)),
            ("col_1", Val::Float(0.5)),
            ("region", text("eu")),
        ])]
    );
    let Val::Map(columns) = &projected[0] else {
        unreachable!("map emits records")
    };
    assert_eq!(
        columns.keys().map(|key| key.as_str()).collect::<Vec<_>>(),
        ["pid", "col_1", "region"]
    );
}

#[tokio::test]
async fn map_projects_a_field_the_record_lacks_as_null_not_as_its_name() {
    let env = with_files().await;
    run(r#"let modified = "outer"; let words = ["plain"]"#, &env).await;
    assert_eq!(
        collect("$files | limit 1 | map name modified", &env).await,
        vec![record(&[
            ("name", text("file1.txt")),
            ("modified", Val::Null)
        ])]
    );
    assert_eq!(
        collect("$words | map name", &env).await,
        vec![record(&[("name", Val::Null)])]
    );
}

#[tokio::test]
async fn sort_orders_records_by_a_field_ascending_unless_descending_is_requested() {
    let env = with_files().await;
    let ascending = vec![
        file("file1.txt", 50),
        file("file2.txt", 150),
        file("file3.txt", 300),
    ];
    run(
        r#"let shuffled = [{name: "file2.txt", size: 150}, {name: "file3.txt", size: 300}, {name: "file1.txt", size: 50}]"#,
        &env,
    )
    .await;
    assert_eq!(collect("$shuffled | sort size", &env).await, ascending);
    assert_eq!(collect("$shuffled | sort size asc", &env).await, ascending);
    let mut descending = ascending.clone();
    descending.reverse();
    assert_eq!(
        collect("$shuffled | sort size desc", &env).await,
        descending
    );
}

#[tokio::test]
async fn sort_builtin_reverses_typed_scalars_with_its_reverse_flag() {
    let env = environment();
    run("let ints = [3, 1, 2]", &env).await;
    assert_eq!(
        collect("$ints | sort -r", &env).await,
        vec![Val::Int(3), Val::Int(2), Val::Int(1)],
        "the items stay integers rather than becoming sorted text"
    );
}

#[tokio::test]
async fn sort_places_mixed_types_in_one_total_order() {
    let env = environment();
    run(
        r#"let mixed = [{val: "hello"}, {val: 1.23}, {val: null}, {val: 42}, {val: true}]"#,
        &env,
    )
    .await;
    assert_eq!(
        collect("$mixed | sort val", &env).await,
        [
            Val::Null,
            Val::Bool(true),
            Val::Int(42),
            Val::Float(1.23),
            text("hello"),
        ]
        .map(|value| record(&[("val", value)]))
        .to_vec(),
        "null < bool < int < float < string"
    );
}

#[tokio::test]
async fn chained_stages_compose_left_to_right() {
    let env = with_files().await;
    assert_eq!(
        collect(
            "$files | filter size > 50 | sort name desc | map name",
            &env
        )
        .await,
        vec![
            record(&[("name", text("file3.txt"))]),
            record(&[("name", text("file2.txt"))]),
        ]
    );
}

#[tokio::test]
async fn grep_keeps_matching_text_and_whole_records_matched_on_their_text_fields() {
    let env = environment();
    run(
        r#"let names = ["readme.md", "script.py", "notes.txt"]; let records = [{name: "readme.md", size: 100}, {name: "script.py", size: 200}, {name: "notes.txt", size: 300}]"#,
        &env,
    )
    .await;
    assert_eq!(
        collect(r#"$names | grep "txt""#, &env).await,
        vec![text("notes.txt")]
    );
    assert_eq!(
        collect(r#"$records | grep "txt""#, &env).await,
        vec![record(&[
            ("name", text("notes.txt")),
            ("size", Val::Int(300))
        ])],
        "a matched record keeps its shape and types"
    );
}

#[tokio::test]
async fn grep_patterns_are_regular_expressions() {
    let env = environment();
    run(r#"let files = ["a.tmp", "b.log", "ctmp"]"#, &env).await;
    assert_eq!(
        collect(r#"$files | grep r"\.tmp$""#, &env).await,
        vec![text("a.tmp")],
        "the escaped dot is literal and `$` anchors at the end"
    );
}

#[tokio::test]
async fn grep_filters_multiline_text_one_line_at_a_time() {
    let env = environment();
    assert_eq!(
        collect(r"printf 'alpha\nbeta\nbeta\n' | grep beta", &env).await,
        vec![text("beta"), text("beta")]
    );
    assert_eq!(
        collect(r"printf 'alpha\nbeta\nbeta\n' | grep beta | count", &env).await,
        vec![Val::Int(2)]
    );
}

#[tokio::test]
async fn mark_annotates_matching_text_and_forwards_every_item_in_order() {
    let env = environment();
    run(r#"let fruit = ["apple", "banana", "cherry", "date"]"#, &env).await;
    assert_eq!(
        collect(r#"$fruit | mark "a""#, &env).await,
        vec![
            text("> apple"),
            text("> banana"),
            text("cherry"),
            text("> date"),
        ]
    );
    assert_eq!(
        collect(r#"$fruit | mark "z""#, &env).await,
        ["apple", "banana", "cherry", "date"].map(text).to_vec(),
        "without a match every item passes through unchanged"
    );
}

#[tokio::test]
async fn mark_forwards_structured_records_unchanged() {
    let env = environment();
    run(
        r#"let records = [{name: "readme.md", size: 100}, {name: "script.py", size: 200}]"#,
        &env,
    )
    .await;
    assert_eq!(
        collect(r#"$records | mark ".py""#, &env).await,
        vec![
            record(&[("name", text("readme.md")), ("size", Val::Int(100))]),
            record(&[("name", text("script.py")), ("size", Val::Int(200))]),
        ]
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A structured value is hashed as its serialized encoding.
fn encoding(value: &Val) -> Vec<u8> {
    serde_json::to_vec(value).expect("values serialize")
}

#[tokio::test]
async fn hash_digests_the_whole_stream_into_one_summary_record() {
    let env = environment();
    run("let data = [{val: 10}, {val: 20}]; let none = []", &env).await;
    let (first, second) = (
        record(&[("val", Val::Int(10))]),
        record(&[("val", Val::Int(20))]),
    );
    let stream = [encoding(&first), encoding(&second)].concat();
    assert_eq!(
        collect("$data | hash", &env).await,
        vec![record(&[
            ("_count", Val::Int(2)),
            ("_hash", text(&hex(&fshell_hash::fhash256(&stream)))),
        ])]
    );
    assert_eq!(
        collect("$none | hash", &env).await,
        vec![record(&[
            ("_count", Val::Int(0)),
            ("_hash", text(&hex(&fshell_hash::fhash256(b"")))),
        ])],
        "an empty stream still has a digest"
    );
}

#[tokio::test]
async fn per_record_hash_appends_each_records_own_digest_and_keeps_its_fields() {
    let env = environment();
    run("let data = [{val: 10}, {val: 20}]", &env).await;
    let expected = [10, 20]
        .map(|value| {
            let original = record(&[("val", Val::Int(value))]);
            record(&[
                ("val", Val::Int(value)),
                (
                    "_hash",
                    text(&hex(&fshell_hash::fhash256(&encoding(&original)))),
                ),
            ])
        })
        .to_vec();
    assert_eq!(collect("$data | hash --per-record", &env).await, expected);
}

#[tokio::test]
async fn per_record_hash_of_a_blob_digests_its_raw_bytes() {
    let env = environment();
    let blob = vec![0x00, 0x80, 0xff, 0x41];
    env.vars
        .write()
        .insert("blob".into(), Val::Blob(blob.clone()));
    assert_eq!(
        collect("$blob | hash --per-record", &env).await,
        vec![record(&[
            ("value", Val::Blob(blob.clone())),
            ("_hash", text(&hex(&fshell_hash::fhash256(&blob)))),
        ])]
    );
}

#[tokio::test]
async fn uniq_collapses_adjacent_runs_and_selects_repeated_or_single_runs() {
    let env = environment();
    run("let items = [1, 1, 2, 3, 3, 3, 1]", &env).await;
    let ints = |values: &[i64]| values.iter().copied().map(Val::Int).collect::<Vec<_>>();
    assert_eq!(
        collect("$items | uniq", &env).await,
        ints(&[1, 2, 3, 1]),
        "only adjacent duplicates collapse"
    );
    assert_eq!(collect("$items | uniq -d", &env).await, ints(&[1, 3]));
    assert_eq!(collect("$items | uniq -u", &env).await, ints(&[2, 1]));
}

#[tokio::test]
async fn head_and_tail_take_a_typed_prefix_and_suffix() {
    let env = environment();
    run("let items = [1, 1, 2, 3, 3, 3, 1]", &env).await;
    assert_eq!(
        collect("$items | head -n 2", &env).await,
        vec![Val::Int(1), Val::Int(1)]
    );
    assert_eq!(
        collect("$items | tail -n 2", &env).await,
        vec![Val::Int(3), Val::Int(1)]
    );
}

#[tokio::test]
async fn a_bare_name_bound_by_let_is_a_value_source() {
    let env = environment();
    run("let a = 42", &env).await;
    assert_eq!(collect("a", &env).await, vec![Val::Int(42)]);
}

#[tokio::test]
async fn capture_pipeline_binds_the_collected_values_themselves() {
    let env = with_files().await;
    run("let big = $| $files | filter size > 100 | map name |", &env).await;
    assert_eq!(
        env.vars.read().get("big"),
        Some(&Val::List(vec![
            record(&[("name", text("file2.txt"))]),
            record(&[("name", text("file3.txt"))]),
        ]))
    );
}
