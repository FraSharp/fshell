#![allow(
    clippy::await_holding_lock,
    unused_must_use,
    unused_imports,
    clippy::needless_borrow
)]

use crate::common;
use common::*;
use fshell_core::{Expr, PipelineStage, ResourceHandle, Stmt};
use fshell_engine::{EngineError, ReactiveEvent, execute_pipeline};
use std::path::PathBuf;

#[tokio::test]
async fn test_integration_json_serialize() {
    let env = setup_test_env();
    // Seed a structured Val, then pipe through @json to serialize
    let raw_data = Val::Map({
        let mut m = indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        m.insert(ustr::ustr("name"), Val::String("test".to_string()));
        m.insert(ustr::ustr("value"), Val::Int(42));
        m
    });
    env.vars.write().insert("data".to_string(), raw_data);
    let mut parser = Parser::new("$data | @json");
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1);
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) if items.len() == 1 => match &items[0] {
                Val::String(s) => {
                    assert!(s.contains("name"), "JSON should contain name");
                    assert!(s.contains("test"), "JSON should contain test");
                    assert!(s.contains("42"), "JSON should contain 42");
                }
                other => panic!("Expected Val::String in pipeline output, got {:?}", other),
            },
            other => panic!("Expected Val::List from pipeline, got {:?}", other),
        }
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_deserialize() {
    let env = setup_test_env();
    let json_str = Val::String(r#"{"name":"test","value":42}"#.to_string());
    env.vars.write().insert("json_input".to_string(), json_str);
    let mut parser = Parser::new("$json_input | @json");
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1);
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) if items.len() == 1 => match &items[0] {
                Val::Map(m) => {
                    assert_eq!(
                        m.get(&ustr::ustr("name")),
                        Some(&Val::String("test".to_string()))
                    );
                    assert_eq!(m.get(&ustr::ustr("value")), Some(&Val::Int(42)));
                }
                other => panic!(
                    "Expected Val::Map from JSON deserialization, got {:?}",
                    other
                ),
            },
            other => panic!("Expected Val::List from pipeline, got {:?}", other),
        }
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_multiline_document() {
    let env = setup_test_env();
    let doc = Val::String("{\n  \"name\": \"test\",\n  \"value\": 42\n}".to_string());
    env.vars.write().insert("doc".to_string(), doc);
    let mut parser = Parser::new("$doc | @json");
    let stmts = parser.parse_statements().unwrap();
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) if items.len() == 1 => match &items[0] {
                Val::Map(m) => {
                    assert_eq!(
                        m.get(&ustr::ustr("name")),
                        Some(&Val::String("test".into()))
                    );
                    assert_eq!(m.get(&ustr::ustr("value")), Some(&Val::Int(42)));
                }
                other => panic!("Expected a Map, got {:?}", other),
            },
            other => panic!("Expected one item, got {:?}", other),
        }
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_array_spreads_into_items() {
    let env = setup_test_env();
    env.vars.write().insert(
        "json_array".to_string(),
        Val::String("[1, 2, 3]".to_string()),
    );
    let mut parser = Parser::new("$json_array | @json");
    let stmts = parser.parse_statements().unwrap();
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        assert_eq!(
            res,
            Val::List(vec![Val::Int(1), Val::Int(2), Val::Int(3)]),
            "a top-level array must spread into one item per element"
        );
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_ndjson_streams_independently() {
    let env = setup_test_env();
    let ndjson = Val::String("{\"a\": 1}\n{\"a\": 2}".to_string());
    env.vars.write().insert("ndjson".to_string(), ndjson);
    let mut parser = Parser::new("$ndjson | @json");
    let stmts = parser.parse_statements().unwrap();
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) => assert_eq!(items.len(), 2, "one item per line: {items:?}"),
            other => panic!("Expected a list, got {:?}", other),
        }
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_query_selects_fields() {
    let env = setup_test_env();
    let doc = Val::String(r#"{"users":[{"name":"ada","age":36},{"name":"bob","age":24}]}"#.into());
    env.vars.write().insert("payload".to_string(), doc);
    let mut parser = Parser::new("$payload | json .users[1].name");
    let stmts = parser.parse_statements().unwrap();
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        assert_eq!(res, Val::List(vec![Val::String("bob".to_string())]));
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_query_iterates_arrays() {
    let env = setup_test_env();
    let doc = Val::String(r#"{"users":[{"name":"ada"},{"name":"bob"}]}"#.into());
    env.vars.write().insert("payload".to_string(), doc);
    let mut parser = Parser::new("$payload | json .users[].name");
    let stmts = parser.parse_statements().unwrap();
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        assert_eq!(
            res,
            Val::List(vec![
                Val::String("ada".to_string()),
                Val::String("bob".to_string())
            ])
        );
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_query_missing_path_is_null() {
    let env = setup_test_env();
    env.vars
        .write()
        .insert("payload".to_string(), Val::String(r#"{"a":1}"#.into()));
    let mut parser = Parser::new("$payload | json .missing");
    let stmts = parser.parse_statements().unwrap();
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        assert_eq!(res, Val::List(vec![Val::Null]));
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_invalid_query_fails() {
    let env = setup_test_env();
    env.options.write().interp_mode = fshell_engine::frontend::InterpMode::Native;
    env.vars
        .write()
        .insert("payload".to_string(), Val::String("{}".into()));
    // A builtin's error is the command failing: a status, not an abort. An
    // invalid query is a usage error, status 2.
    fshell_engine::run_script("$payload | json '[x]'", &env)
        .await
        .expect("a failing command does not abort the script");
    assert_eq!(env.exit_code(), 2);
}

#[tokio::test]
async fn test_integration_json_envelope_shaped_object_is_plain_data() {
    let env = setup_test_env();
    // A JSON object that happens to carry `type` and `value` keys is data,
    // not a hidden encoding of an internal value.
    let doc = Val::String(r#"{"type":"Map","value":[["a",1]]}"#.to_string());
    env.vars.write().insert("json_doc".to_string(), doc);
    let mut parser = Parser::new("$json_doc | @json");
    let stmts = parser.parse_statements().unwrap();
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) if items.len() == 1 => match &items[0] {
                Val::Map(m) => {
                    assert_eq!(m.get(&ustr::ustr("type")), Some(&Val::String("Map".into())));
                    assert!(m.contains_key(&ustr::ustr("value")));
                }
                other => panic!("Expected a plain Map, got {:?}", other),
            },
            other => panic!("Expected one item, got {:?}", other),
        }
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_json_invalid() {
    let env = setup_test_env();
    // Seed an invalid JSON string, pipe through @json, expect error
    let bad_json = Val::String("not valid json".to_string());
    env.vars.write().insert("bad_json".to_string(), bad_json);
    let mut parser = Parser::new("$bad_json | @json");
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1);
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let result = eval_expr(expr, &env).await;
        assert!(
            result.is_err(),
            "Expected error from invalid JSON, got {:?}",
            result
        );
        assert!(
            result.unwrap_err().message().contains("JSON parse error"),
            "Expected JSON parse error message"
        );
    } else {
        panic!("Expected Stmt::Expr");
    }
}

#[tokio::test]
async fn test_integration_table_output() {
    let env = setup_test_env();
    // Seed structured data and pipe through @table
    let data = Val::List(vec![Val::Map({
        let mut m = indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        m.insert(ustr::ustr("name"), Val::String("test.rs".to_string()));
        m.insert(ustr::ustr("size"), Val::Int(42));
        m
    })]);
    env.vars.write().insert("data".to_string(), data);
    let mut parser = Parser::new("$data | @table");
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1);
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) if items.len() == 1 => {
                if let Val::String(table) = &items[0] {
                    assert!(table.contains("name"));
                    assert!(table.contains("test.rs"));
                    assert!(table.contains("42"));
                } else {
                    panic!("Expected Val::String");
                }
            }
            other => panic!("Expected single Val::String in list, got {:?}", other),
        }
    }
}

#[tokio::test]
async fn test_integration_bar_output() {
    let env = setup_test_env();
    let data = Val::List(vec![Val::Map({
        let mut m = indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        m.insert(ustr::ustr("ext"), Val::String("rs".to_string()));
        m.insert(ustr::ustr("count"), Val::Int(100));
        m
    })]);
    env.vars.write().insert("data".to_string(), data);
    let mut parser = Parser::new("$data | @bar");
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1);
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) if items.len() == 1 => {
                if let Val::String(chart) = &items[0] {
                    assert!(chart.contains("rs"));
                    assert!(chart.contains("100"));
                } else {
                    panic!("Expected Val::String");
                }
            }
            other => panic!("Expected single Val::String, got {:?}", other),
        }
    }
}

#[tokio::test]
async fn test_integration_shortcut_reminders() {
    let env = setup_test_env();

    // 1. Declare shortcut function
    let mut parser = Parser::new("fn ll() { ls -la }");
    let stmts = parser.parse_statements().unwrap();
    eval_stmt(&stmts[0], &env, false).await.unwrap();

    // 2. Parse equivalent manual command
    let mut parser_manual = Parser::new("ls -la");
    let stmts_manual = parser_manual.parse_statements().unwrap();

    // 3. Verify AST structurally matches
    let fns = env.fns.read();
    let fshell_engine::FnDef { params, body, .. } = &**fns.get("ll").unwrap();
    assert!(params.is_empty());
    assert_eq!(body.len(), 1);
    // Structure, not position: the body was parsed at a different offset, so
    // the spans legitimately differ.
    let call = |stmt: &Stmt| match stmt.unpack() {
        Stmt::Expr(expr) => match expr.unpack() {
            Expr::Pipeline(pipeline) => match pipeline.stages.as_slice() {
                [
                    PipelineStage::CommandCall {
                        name, args, env, ..
                    },
                ] => (name.clone(), args.clone(), env.clone()),
                other => panic!("expected one command call, got {other:?}"),
            },
            other => panic!("expected a pipeline, got {other:?}"),
        },
        other => panic!("expected an expression statement, got {other:?}"),
    };
    assert_eq!(call(&body[0]), call(&stmts_manual[0]));
}

#[tokio::test]
async fn test_integration_persistent_caps() {
    let (tmp, orig, _guard) = setup_config_test();
    let path = tmp.path().join(".config/fsh/caps.json");

    let env = setup_test_env();
    let action = fshell_engine::CapAction::ReadFile(std::path::PathBuf::from("/etc/hosts"));
    let handle = action.to_resource_handle();

    // Simulate saving capability persistently
    {
        let mut caps = env.caps.caps.write();
        caps.grant(handle.clone());
        if let Ok(content) = serde_json::to_string(&caps.held) {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(&path, content);
        }
    }

    // Load new registry and verify it loaded the persistent capability
    let new_caps =
        fshell_capabilities::CapsRegistry::new_with_defaults(std::path::PathBuf::from("."));
    assert!(new_caps.check_read_file(std::path::Path::new("/etc/hosts")));

    teardown_config_test(&orig);
}

#[tokio::test]
async fn test_integration_which_builtin() {
    let env = setup_test_env();
    let mut parser = Parser::new("which ls");
    let stmts = parser.parse_statements().unwrap();
    if let Stmt::Expr(fshell_core::ast::Expr::Pipeline(pipeline)) = stmts[0].unpack() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(100);
        let env_clone = env.clone();
        let pipeline_clone = pipeline.clone();
        tokio::spawn(async move {
            fshell_engine::execute_pipeline(&pipeline_clone, &env_clone, tx.into())
                .await
                .unwrap();
        });
        let mut results = Vec::new();
        while let Some(payload) = rx.recv().await {
            if let fshell_engine::PipelinePayload::Data(val) = payload {
                results.push((*val).clone());
            }
        }
        assert!(!results.is_empty());
        if let Val::String(path) = &results[0] {
            assert!(path.contains("bin/ls") || path.contains("/ls"));
        } else {
            panic!("Expected String path");
        }
    }
}

#[tokio::test]
async fn test_integration_touch_rm_mkdir() {
    let env = setup_test_env();
    let tmp = std::env::temp_dir().join(format!("fshell_int_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    {
        let mut caps = env.caps.caps.write();
        caps.grant(fshell_core::ResourceHandle::ReadFile(tmp.clone()));
        caps.grant(fshell_core::ResourceHandle::WriteFile(tmp.clone()));
        caps.grant(fshell_core::ResourceHandle::ReadDir(tmp.clone()));
        caps.grant(fshell_core::ResourceHandle::WriteDir(tmp.clone()));
    }

    let test_file = tmp.join("test.txt");
    let test_dir = tmp.join("newdir");

    let touch_cmd = format!("touch {:?}", test_file.to_string_lossy());
    let mut parser = Parser::new(&touch_cmd);
    let stmts = parser.parse_statements().unwrap();
    eval_stmt(&stmts[0], &env, false).await.unwrap();
    assert!(test_file.exists());

    let rm_cmd = format!("rm {:?}", test_file.to_string_lossy());
    let mut parser = Parser::new(&rm_cmd);
    let stmts = parser.parse_statements().unwrap();
    eval_stmt(&stmts[0], &env, false).await.unwrap();
    assert!(!test_file.exists());

    let mkdir_cmd = format!("mkdir {:?}", test_dir.to_string_lossy());
    let mut parser = Parser::new(&mkdir_cmd);
    let stmts = parser.parse_statements().unwrap();
    eval_stmt(&stmts[0], &env, false).await.unwrap();
    assert!(test_dir.is_dir());

    let test_file2 = tmp.join("test2.txt");
    std::fs::write(&test_file2, "hello\nworld").unwrap();
    let cat_cmd = format!("cat {:?}", test_file2.to_string_lossy());
    let mut parser = Parser::new(&cat_cmd);
    let stmts = parser.parse_statements().unwrap();
    let results = if let Stmt::Expr(expr) = stmts[0].unpack()
        && let Expr::Pipeline(pipeline) = expr.unpack()
    {
        fshell_engine::collect_pipeline(pipeline, &env)
            .await
            .unwrap()
    } else {
        panic!("Expected pipeline statement, got {:?}", stmts[0].unpack());
    };
    assert_eq!(results.len(), 2);
    assert_eq!(results[0], Val::String("hello".to_string()));
    assert_eq!(results[1], Val::String("world".to_string()));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn test_integration_cat_short_circuit() {
    let env = setup_test_env();
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("fshell_cat_test.txt");
    let _ = std::fs::remove_file(&test_file);

    std::fs::write(&test_file, "hello\nworld\n").unwrap();

    // Grant read permission
    {
        let mut caps = env.caps.caps.write();
        caps.grant(ResourceHandle::ReadFile(test_file.clone()));
    }

    // Command: cat <test_file>
    let script = format!("cat \"{}\"", test_file.to_string_lossy().escape_default());
    let mut parser = Parser::new(&script);
    let stmts = parser.parse_statements().unwrap();
    let pipeline = match stmts[0].clone().into_unpack() {
        Stmt::Expr(expr) => match expr.into_unpack() {
            Expr::Pipeline(p) => p,
            _ => panic!("Expected Expr::Pipeline"),
        },
        _ => panic!("Expected Stmt::Expr"),
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel(100);
    execute_pipeline(&pipeline, &env, tx.into()).await.unwrap();

    let mut results = Vec::new();
    while let Some(payload) = rx.recv().await {
        match payload {
            PipelinePayload::Data(v) => results.push((*v).clone()),
            PipelinePayload::Bytes(b) => {
                results.push(Val::String(String::from_utf8_lossy(&b).into_owned()))
            }
            PipelinePayload::Control(d) => panic!("Unexpected error: {d:?}"),
        }
    }

    // Bound for the terminal, the file's text arrives exactly as stored.
    let text: String = results.iter().map(Val::to_text).collect();
    assert_eq!(text, "hello\nworld\n");

    let _ = std::fs::remove_file(&test_file);
}

#[tokio::test]
async fn test_integration_ls_drain() {
    let env = setup_test_env();
    let mut parser = Parser::new("ls");
    let stmts = parser.parse_statements().unwrap();
    let pipeline = match stmts[0].unpack() {
        Stmt::Expr(expr) => match expr.unpack() {
            Expr::Pipeline(p) => p.clone(),
            _ => panic!("Expected pipeline"),
        },
        _ => panic!("Expected expression"),
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel(100);
    let tx_err = tx.clone();
    let mut env_clone = env.clone();
    env_clone.is_captured = true;
    let pipeline_clone = pipeline.clone();

    tokio::spawn(async move {
        if let Err(e) = execute_pipeline(&pipeline_clone, &env_clone, tx.into()).await {
            let _ = tx_err.send(PipelinePayload::diagnostic(e)).await;
        }
    });

    let mut results = Vec::new();
    while let Some(payload) = rx.recv().await {
        match payload {
            PipelinePayload::Data(v) => results.push((*v).clone()),
            PipelinePayload::Bytes(b) => {
                results.push(Val::String(String::from_utf8_lossy(&b).into_owned()))
            }
            PipelinePayload::Control(_) => {}
        }
    }
    assert!(!results.is_empty());
}

#[tokio::test]
async fn test_phase3_builtins_integration() {
    let env = setup_test_env();

    // 1. test and [ ]
    let script = "let t1 = $(test -n \"\")\n\
                  let t2 = $(test -z \"\")\n\
                  let t3 = $([ \"a\" = \"a\" ])\n\
                  let t4 = $([ \"a\" != \"b\" ])\n\
                  let t5 = $(test 3 -gt 1)";
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    {
        let vars = env.vars.read();
        // A substitution is one value: the single result a command produced.
        assert_eq!(vars.get("t1"), Some(&Val::Bool(false)));
        assert_eq!(vars.get("t2"), Some(&Val::Bool(true)));
        assert_eq!(vars.get("t3"), Some(&Val::Bool(true)));
        assert_eq!(vars.get("t4"), Some(&Val::Bool(true)));
        assert_eq!(vars.get("t5"), Some(&Val::Bool(true)));
    }

    // 2. printf
    let script = "let p1 = $(printf \"hello %s %d\" \"world\" 42)";
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    eval_stmt(&stmts[0], &env, false).await.unwrap();
    {
        let vars = env.vars.read();
        assert_eq!(
            vars.get("p1"),
            Some(&Val::String("hello world 42".to_string()))
        );
    }

    // 3. true / false
    let script = "let tr = $(true)\n\
                  let fa = $(false)";
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    {
        let vars = env.vars.read();
        assert_eq!(vars.get("tr"), Some(&Val::Bool(true)));
        assert_eq!(vars.get("fa"), Some(&Val::Bool(false)));
    }

    // 4. sleep
    let script = "sleep 5ms";
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    let start = std::time::Instant::now();
    eval_stmt(&stmts[0], &env, false).await.unwrap();
    assert!(start.elapsed() >= std::time::Duration::from_millis(5));

    // 5. echo options
    let script = "let e1 = $(echo -n \"hello\")\n\
                  let e2 = $(echo -e \"hello\\tworld\")";
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    {
        let vars = env.vars.read();
        // `echo -n` appends a NUL sentinel only for terminal writers; captured
        // values must be clean (the sentinel is stripped at the capture boundary).
        assert_eq!(vars.get("e1"), Some(&Val::String("hello".to_string())));
        assert_eq!(
            vars.get("e2"),
            Some(&Val::String("hello\tworld".to_string()))
        );
    }
}

#[tokio::test]
async fn test_string_split() {
    let env = setup_test_env();
    let script = r#"let text = "hello world"; let result = $text | string split " ""#;
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    let vars = env.vars.read();
    assert_eq!(
        vars.get("result"),
        Some(&Val::List(vec![Val::List(vec![
            Val::String("hello".to_string()),
            Val::String("world".to_string()),
        ])]))
    );
}

#[tokio::test]
async fn test_string_upper() {
    let env = setup_test_env();
    let script = r#"let text = "hello"; let result = $text | string upper"#;
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    let vars = env.vars.read();
    assert_eq!(
        vars.get("result"),
        Some(&Val::List(vec![Val::String("HELLO".to_string())]))
    );
}

#[tokio::test]
async fn test_string_lower() {
    let env = setup_test_env();
    let script = r#"let text = "WORLD"; let result = $text | string lower"#;
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    let vars = env.vars.read();
    assert_eq!(
        vars.get("result"),
        Some(&Val::List(vec![Val::String("world".to_string())]))
    );
}

#[tokio::test]
async fn test_string_trim() {
    let env = setup_test_env();
    let script = r#"let text = "  hello  "; let result = $text | string trim"#;
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    let vars = env.vars.read();
    assert_eq!(
        vars.get("result"),
        Some(&Val::List(vec![Val::String("hello".to_string())]))
    );
}

#[tokio::test]
async fn test_string_contains() {
    let env = setup_test_env();
    let script = r#"let text = "hello world"; let result = $text | string contains "world""#;
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    let vars = env.vars.read();
    assert_eq!(vars.get("result"), Some(&Val::List(vec![Val::Bool(true)])));
}

#[tokio::test]
async fn test_string_starts_with() {
    let env = setup_test_env();
    let script = r#"let text = "hello"; let result = $text | string starts-with "hel""#;
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    let vars = env.vars.read();
    assert_eq!(vars.get("result"), Some(&Val::List(vec![Val::Bool(true)])));
}

#[tokio::test]
async fn test_string_ends_with() {
    let env = setup_test_env();
    let script = r#"let text = "hello"; let result = $text | string ends-with "llo""#;
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    let vars = env.vars.read();
    assert_eq!(vars.get("result"), Some(&Val::List(vec![Val::Bool(true)])));
}

#[tokio::test]
async fn test_string_substring() {
    let env = setup_test_env();
    let script = r#"let text = "hello world"; let result = $text | string substring 0 5"#;
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, &env, false).await.unwrap();
    }
    let vars = env.vars.read();
    assert_eq!(
        vars.get("result"),
        Some(&Val::List(vec![Val::String("hello".to_string())]))
    );
}

#[tokio::test]
async fn test_integration_disabled_builtins() {
    let env = setup_test_env();

    // By default, echo is a builtin
    assert!(env.get_builtin("echo").is_some());
    assert!(env.get_all_builtins().contains(&"echo".to_string()));

    // Disable echo
    {
        let mut opts = env.options.write();
        opts.disabled_builtins = vec!["echo".to_string()];
        env.invalidate_builtins_cache();
    }

    // Now echo is not a builtin
    assert!(env.get_builtin("echo").is_none());
    assert!(!env.get_all_builtins().contains(&"echo".to_string()));
}

#[tokio::test]
async fn test_integration_pushd_popd_dirs_streaming() {
    let _cwd_guard = CwdGuard::new_temp();
    let env = setup_test_env();

    // pushd /tmp | ...
    let script = "let p = $| pushd /tmp |";
    let mut parser = fshell_core::Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    fshell_engine::eval_stmt(&stmts[0], &env, false)
        .await
        .unwrap();

    let vars = env.vars.read();
    let p = vars.get("p").unwrap();
    if let Val::List(items) = p {
        assert_eq!(items.len(), 1);
        if let Val::String(s) = &items[0] {
            assert!(s.contains("/tmp") || s.contains("/private/tmp"));
        } else {
            panic!("Expected Val::String in p items, got {:?}", items[0]);
        }
    } else {
        panic!("Expected Val::List for p, got {:?}", p);
    }
}

#[tokio::test]
async fn test_select_builtin_args() {
    let env = setup_test_env();
    let mut guard = EnvVarGuard::new();
    guard.set("FSH_TEST_SELECT_INDEX", "2");

    let mut parser = Parser::new("select foo bar baz");
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1);
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0], Val::String("baz".to_string()));
            }
            Val::String(s) => {
                assert_eq!(s, "baz");
            }
            other => panic!("Expected selected item, got {:?}", other),
        }
    }
}

#[tokio::test]
async fn test_select_builtin_pipeline() {
    let env = setup_test_env();
    let mut guard = EnvVarGuard::new();
    guard.set("FSH_TEST_SELECT_INDEX", "1");

    env.vars.write().insert(
        "items".to_string(),
        Val::List(vec![
            Val::String("apple".into()),
            Val::String("banana".into()),
            Val::String("cherry".into()),
        ]),
    );

    let mut parser = Parser::new("$items | select");
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1);
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0], Val::String("banana".to_string()));
            }
            Val::String(s) => {
                assert_eq!(s, "banana");
            }
            other => panic!("Expected selected item, got {:?}", other),
        }
    }
}

#[tokio::test]
async fn test_select_builtin_multi_pipeline() {
    let env = setup_test_env();
    let mut guard = EnvVarGuard::new();
    guard.set("FSH_TEST_SELECT_INDICES", "0,2");

    env.vars.write().insert(
        "items".to_string(),
        Val::List(vec![
            Val::String("apple".into()),
            Val::String("banana".into()),
            Val::String("cherry".into()),
        ]),
    );

    let mut parser = Parser::new("$items | select -m");
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1);
    if let Stmt::Expr(expr) = stmts[0].unpack() {
        let res = eval_expr(expr, &env).await.unwrap();
        match res {
            Val::List(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0], Val::String("apple".to_string()));
                assert_eq!(items[1], Val::String("cherry".to_string()));
            }
            other => panic!("Expected list of selected items, got {:?}", other),
        }
    }
}
