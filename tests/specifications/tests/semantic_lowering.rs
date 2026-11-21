// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A semantic action means the same thing however it is spoken and written:
//! every prompt of the evaluation corpus validates to the issues it expects
//! and lowers to both targets, the fsh rendering reads back as the pipeline it
//! was lowered from, and the lowered pipeline runs. An action lowered to fsh
//! carries the user's operands as data: a name is never read as a pattern,
//! whichever operator the lowering compares it with.

use fshell_core::{Expr, Parser, Pipeline, Stmt, Val};
use fshell_engine::{Env, collect_pipeline};
use fshell_semantic::{
    Action, FindFiles, Intent, ListProcesses, Os, Platform, ProcessFilter, UtilitySet, lower_fsh,
    render_fsh, render_posix, validate_intent,
};
use serde_json::Value;
use std::io;

#[test]
fn a_process_name_is_matched_literally() {
    let platform = Platform::new(Os::Linux, UtilitySet::of(["ps"]));
    let action = Action::ListProcesses(ListProcesses {
        filter: Some(ProcessFilter {
            name_contains: Some("a.b(1)+[x]".to_string()),
            ..Default::default()
        }),
        ..Default::default()
    });
    assert_eq!(
        render_fsh(&action, &platform).expect("process listing lowers to fsh"),
        r#"ps | filter command ~ "a\.b\(1\)\+\[x\]""#
    );
}

fn lowering_platform() -> Platform {
    Platform::new(
        Os::MacOs,
        UtilitySet::of([
            "rg", "grep", "find", "lsof", "df", "du", "vm_stat", "uname", "docker",
        ]),
    )
}

/// One prompt of the corpus with the semantics a model is expected to give it.
struct Case {
    id: String,
    intent: Intent,
    expect_issues: Vec<String>,
}

fn corpus() -> io::Result<Vec<Case>> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/semantic/corpus.json");
    let Value::Array(entries) = serde_json::from_slice(&std::fs::read(path)?)? else {
        return Err(io::Error::other("the corpus is an array of cases"));
    };
    entries
        .into_iter()
        .map(|entry| {
            let text = |field: &str| entry[field].as_str().map(str::to_owned);
            let id = text("id").ok_or_else(|| io::Error::other("a case has an id"))?;
            let intent = serde_json::from_value(entry["expected"].clone())?;
            let expect_issues = entry["expect_issues"]
                .as_array()
                .map(|issues| {
                    issues
                        .iter()
                        .filter_map(|issue| issue.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            Ok(Case {
                id,
                intent,
                expect_issues,
            })
        })
        .collect()
}

#[test]
fn every_corpus_prompt_validates_to_its_issues_and_lowers_to_both_targets() -> io::Result<()> {
    let cases = corpus()?;
    assert!(!cases.is_empty(), "the corpus holds cases");
    let platform = lowering_platform();
    for case in &cases {
        let mut actual: Vec<String> = validate_intent(&case.intent)
            .iter()
            .map(|issue| issue.param().to_string())
            .collect();
        actual.sort();
        let mut expected = case.expect_issues.clone();
        expected.sort();
        assert_eq!(actual, expected, "case {}", case.id);

        if let Some(action) = &case.intent.action
            && expected.is_empty()
        {
            render_fsh(action, &platform).map_err(|error| {
                io::Error::other(format!("case {}: fsh lowering: {error}", case.id))
            })?;
            render_posix(action, &platform).map_err(|error| {
                io::Error::other(format!("case {}: posix lowering: {error}", case.id))
            })?;
        }
    }
    Ok(())
}

/// A tree without the `Spanned` wrappers the parser adds, which record where
/// text was and which a rewrite of the same program may change.
fn unspanned(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            if let Some(Value::Object(spanned)) = map.get("Spanned")
                && map.len() == 1
                && let Some(inner) = spanned.get("expr").or_else(|| spanned.get("stmt"))
            {
                return unspanned(inner.clone());
            }
            Value::Object(map.into_iter().map(|(k, v)| (k, unspanned(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(unspanned).collect()),
        other => other,
    }
}

fn tree(statements: &[Stmt]) -> io::Result<Value> {
    Ok(unspanned(serde_json::to_value(statements)?))
}

fn pipeline_tree(pipeline: &Pipeline) -> io::Result<Value> {
    tree(&[Stmt::Expr(Expr::Pipeline(pipeline.clone()))])
}

#[test]
fn rendered_fsh_reads_back_as_the_pipeline_it_was_lowered_from() -> io::Result<()> {
    let platform = lowering_platform();
    let mut lowered_any = false;
    for case in corpus()? {
        let Some(action) = case.intent.action else {
            continue;
        };
        let Ok(pipeline) = lower_fsh(&action, &platform) else {
            continue;
        };
        lowered_any = true;
        let rendered = render_fsh(&action, &platform).expect("a lowered action renders");
        let parsed = Parser::new(&rendered).parse_statements().map_err(|error| {
            io::Error::other(format!(
                "case {}: {rendered} does not parse: {error}",
                case.id
            ))
        })?;
        assert_eq!(
            tree(&parsed)?,
            pipeline_tree(&pipeline)?,
            "case {}: {rendered}",
            case.id
        );
    }
    assert!(lowered_any);
    Ok(())
}

#[test]
fn one_action_renders_differently_for_each_target() -> io::Result<()> {
    let action = corpus()?
        .into_iter()
        .find(|case| case.id == "find_logs")
        .and_then(|case| case.intent.action)
        .expect("the corpus holds find_logs with an action");
    let platform = lowering_platform();
    assert_eq!(
        render_fsh(&action, &platform).expect("find_logs lowers to fsh"),
        r#"ff "." "size" ">=" 500000000 "modified" "<" "604800s" | filter name ~ "\.log\$""#
    );
    assert_eq!(
        render_posix(&action, &platform).expect("find_logs lowers to posix"),
        "find '.' -name '*.log' -size +500000000c -mmin -10080"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lowered_pipeline_runs_and_returns_what_the_action_names() -> io::Result<()> {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    let directory = tempfile::tempdir()?;
    for name in ["a.log", "b.log", "c.txt"] {
        std::fs::write(directory.path().join(name), name)?;
    }
    let action = Action::FindFiles(FindFiles {
        root: Some(directory.path().display().to_string()),
        extension: Some("log".to_string()),
        ..Default::default()
    });
    let platform = Platform::new(Os::current(), UtilitySet::empty());
    let pipeline = lower_fsh(&action, &platform).expect("find_files lowers to fsh");
    let results = collect_pipeline(&pipeline, &env)
        .await
        .expect("the lowered pipeline runs");
    let mut names = results
        .iter()
        .map(|record| match record {
            Val::Map(map) => map
                .get(&ustr::ustr("name"))
                .map(Val::to_text)
                .ok_or_else(|| io::Error::other("each record names its file")),
            other => Err(io::Error::other(format!(
                "expected a record, got {other:?}"
            ))),
        })
        .collect::<io::Result<Vec<String>>>()?;
    names.sort();
    assert_eq!(names, ["a.log", "b.log"]);
    Ok(())
}
