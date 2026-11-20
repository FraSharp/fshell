//! The interactive session keeps the results it shows, numbered from 1 and
//! bounded in count and size, and `out` emits one of them again, by number,
//! by place from the newest, or by the ledger entry that produced it.

use fshell_core::diagnostic::ErrorCode;
use fshell_core::{Expr, FxIndexMap, Parser, Pipeline, Stmt, Val};
use fshell_engine::results::{KEPT_BYTES, KEPT_RESULTS, ResultLog};
use fshell_engine::{Env, collect_pipeline};
use ustr::ustr;

fn record(name: &str, size: i64) -> Val {
    let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
    map.insert(ustr("name"), Val::String(name.to_string()));
    map.insert(ustr("size"), Val::Int(size));
    Val::Map(map)
}

fn environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    {
        let mut log = env.results.lock();
        log.record(
            "ls",
            Some(40),
            Val::List(vec![record("a", 1), record("b", 2)]),
        );
        log.record("1 + 2", Some(41), Val::Int(3));
        log.record("ps", None, Val::List(vec![record("c", 3)]));
    }
    env
}

fn pipeline(source: &str) -> Pipeline {
    let stmts = Parser::new(source)
        .parse_statements()
        .expect("a native pipeline");
    match stmts.first().map(Stmt::unpack) {
        Some(Stmt::Expr(expr)) => match expr.unpack() {
            Expr::Pipeline(pipeline) => pipeline.clone(),
            other => unreachable!("{source} is not a pipeline: {other:?}"),
        },
        other => unreachable!("{source} is not an expression: {other:?}"),
    }
}

async fn run(source: &str, env: &Env) -> Result<Vec<Val>, fshell_core::Diagnostic> {
    collect_pipeline(&pipeline(source), env).await
}

#[test]
fn results_are_numbered_in_the_order_they_were_shown() {
    let mut log = ResultLog::default();
    assert_eq!(log.record("a", Some(7), Val::Int(1)), Some(1));
    assert_eq!(log.record("b", None, Val::Int(2)), Some(2));
    let last = log.back(1).expect("the last result");
    assert_eq!((last.number, last.command.as_str()), (2, "b"));
    let first = log.back(2).expect("the result before it");
    assert_eq!((first.number, first.history_id), (1, Some(7)));
    assert!(log.back(0).is_none());
    assert!(log.back(3).is_none());
    assert_eq!(log.for_history_id(7).map(|result| result.number), Some(1));
    let numbers: Vec<u64> = log.newest_first().iter().map(|r| r.number).collect();
    assert_eq!(numbers, vec![2, 1]);
}

#[test]
fn the_oldest_results_leave_once_the_log_is_full() {
    let mut log = ResultLog::default();
    for n in 0..=KEPT_RESULTS {
        log.record("n", None, Val::Int(i64::try_from(n).unwrap_or_default()));
    }
    let kept = log.newest_first();
    assert_eq!(kept.len(), KEPT_RESULTS);
    assert_eq!(kept.last().map(|result| result.number), Some(2));
    assert_eq!(log.back(1).map(|result| result.number), Some(101));
}

#[test]
fn a_result_larger_than_the_whole_budget_is_not_kept() {
    let mut log = ResultLog::default();
    log.record("small", None, Val::Int(1));
    let huge = Val::String("x".repeat(KEPT_BYTES + 1));
    assert_eq!(log.record("huge", None, huge), None);
    assert_eq!(log.back(1).map(|result| result.number), Some(1));
}

#[test]
fn results_past_the_size_budget_push_the_oldest_out() {
    let mut log = ResultLog::default();
    let half = || Val::String("x".repeat(KEPT_BYTES / 2));
    log.record("first", None, half());
    log.record("second", None, half());
    log.record("third", None, half());
    let numbers: Vec<u64> = log.newest_first().iter().map(|r| r.number).collect();
    assert_eq!(numbers, vec![3]);
}

#[tokio::test]
async fn out_alone_emits_the_last_result_record_by_record() {
    let env = environment();
    assert_eq!(run("out", &env).await, Ok(vec![record("c", 3)]));
}

#[tokio::test]
async fn out_picks_a_result_by_number_place_or_ledger_entry() {
    let env = environment();
    let listing = Ok(vec![record("a", 1), record("b", 2)]);
    assert_eq!(run("out 1", &env).await, listing);
    assert_eq!(run("out --back 3", &env).await, listing);
    assert_eq!(run("out --id 40", &env).await, listing);
    assert_eq!(run("out --back 2", &env).await, Ok(vec![Val::Int(3)]));
}

#[tokio::test]
async fn a_kept_result_feeds_the_stages_after_it() {
    let env = environment();
    assert_eq!(
        run("out 1 | filter size > 1 | map name", &env).await,
        Ok(vec![{
            let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            map.insert(ustr("name"), Val::String("b".to_string()));
            Val::Map(map)
        }])
    );
}

#[tokio::test]
async fn out_lists_what_the_session_kept() {
    let env = environment();
    let listed = run("out --list | map number id command items", &env)
        .await
        .expect("the listing");
    let rows: Vec<(i64, Val, String, i64)> = listed
        .iter()
        .map(|row| {
            let Val::Map(map) = row else {
                unreachable!("a listing row is a record: {row:?}");
            };
            let int = |key: &str| match map.get(&ustr(key)) {
                Some(Val::Int(n)) => *n,
                other => unreachable!("{key} is an integer: {other:?}"),
            };
            (
                int("number"),
                map.get(&ustr("id")).cloned().unwrap_or(Val::Null),
                map.get(&ustr("command"))
                    .map(Val::to_text)
                    .unwrap_or_default(),
                int("items"),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (3, Val::Null, "ps".to_string(), 1),
            (2, Val::Int(41), "1 + 2".to_string(), 1),
            (1, Val::Int(40), "ls".to_string(), 2),
        ]
    );
}

#[tokio::test]
async fn a_listing_names_only_the_fields_it_carries() {
    let env = environment();
    let error = run("out --list | sort sise", &env)
        .await
        .expect_err("the listing has no `sise`");
    assert_eq!(error.code(), ErrorCode::UnknownField, "{error:?}");
}
