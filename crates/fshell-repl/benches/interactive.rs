// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![allow(deprecated, clippy::all, clippy::unwrap_used)]
use criterion::{Criterion, black_box, criterion_group, criterion_main};
use fshell_core::Val;
use fshell_engine::Env;
use fshell_repl::autocomplete::Completer;
use fshell_repl::{FshellCompleter, fuzzy};

fn make_completer_with_vars() -> FshellCompleter {
    let env = Env::new();
    fshell_builtins::init(&env);
    fshell_bridge::init(&env);

    // Add some variables for autocompletion testing
    {
        let mut vars = env.vars.write();
        vars.insert("my_test_var_1".to_string(), Val::Int(1));
        vars.insert(
            "my_test_var_2".to_string(),
            Val::String("hello".to_string()),
        );
        vars.insert("another_variable".to_string(), Val::Bool(true));
    }

    FshellCompleter { env, cancel: None }
}

fn autocomplete_bench(c: &mut Criterion) {
    let mut completer = make_completer_with_vars();

    c.bench_function("repl/complete_builtin", |b| {
        b.iter(|| {
            let results = completer.complete(black_box("he"), 2);
            black_box(results);
        })
    });

    c.bench_function("repl/complete_keyword", |b| {
        b.iter(|| {
            let results = completer.complete(black_box("le"), 2);
            black_box(results);
        })
    });

    c.bench_function("repl/complete_operator", |b| {
        b.iter(|| {
            let results = completer.complete(black_box(" |"), 2);
            black_box(results);
        })
    });

    c.bench_function("repl/complete_builtin_flags", |b| {
        b.iter(|| {
            let results = completer.complete(black_box("ls -"), 4);
            black_box(results);
        })
    });

    c.bench_function("repl/complete_variables", |b| {
        b.iter(|| {
            let results = completer.complete(black_box("$my_"), 4);
            black_box(results);
        })
    });
}

fn fuzzy_matching_bench(c: &mut Criterion) {
    let query = "ls";
    let candidate = "crates/fshell-repl/src/lib.rs";

    c.bench_function("repl/fuzzy_score_simple", |b| {
        b.iter(|| {
            let score = fuzzy::fuzzy_score(
                black_box(query),
                black_box(candidate),
                fuzzy::FuzzyKind::Simple,
            );
            black_box(score);
        })
    });

    c.bench_function("repl/fuzzy_score_smart", |b| {
        b.iter(|| {
            let score = fuzzy::fuzzy_score(
                black_box(query),
                black_box(candidate),
                fuzzy::FuzzyKind::Smart,
            );
            black_box(score);
        })
    });
}

fn history_sqlite_bench(c: &mut Criterion) {
    // A ledger of its own, so the benchmark never touches the real history.
    let temp_dir = tempfile::tempdir().unwrap();
    let store = fshell_history::HistoryStore::open(temp_dir.path().join("bench.db"))
        .expect("benchmark ledger");

    c.bench_function("repl/history_insert", |b| {
        let mut i = 0i64;
        b.iter(|| {
            i += 1;
            let command = format!("echo hello {i}");
            let run = store
                .record(&fshell_history::NewEntry {
                    command: &command,
                    timestamp_ms: 1_600_000_000_000 + i,
                    invocation: fshell_history::Invocation::Interactive,
                    origin: &fshell_history::Origin {
                        cwd: "/tmp".to_string(),
                        session_id: "sess_123".to_string(),
                        hostname: "localhost".to_string(),
                        username: "user".to_string(),
                    },
                })
                .expect("recorded");
            black_box(run.id());
            run.finish(0);
        })
    });

    // Seed 1,000 items to query
    for i in 1..1000 {
        let command = if i % 10 == 0 {
            format!("cargo build --release {i}")
        } else {
            format!("ls -la {i}")
        };
        store
            .record(&fshell_history::NewEntry {
                command: &command,
                timestamp_ms: 1_600_000_000_000 + i as i64,
                invocation: fshell_history::Invocation::Interactive,
                origin: &fshell_history::Origin {
                    cwd: if i % 2 == 0 { "/tmp" } else { "/usr/bin" }.to_string(),
                    session_id: format!("sess_{}", i % 5),
                    hostname: "localhost".to_string(),
                    username: "user".to_string(),
                },
            })
            .expect("seeded")
            .finish(if i % 5 == 0 { 1 } else { 0 });
    }

    c.bench_function("repl/history_query_all", |b| {
        b.iter(|| {
            let results = store.query(black_box(&fshell_history::HistoryQuery::default()));
            black_box(results.expect("queried"));
        })
    });

    c.bench_function("repl/history_query_filtered", |b| {
        b.iter(|| {
            let results = store.query(black_box(&fshell_history::HistoryQuery {
                limit: Some(100),
                command: Some("cargo".into()),
                cwd: Some("/tmp".into()),
                exit_code: Some(0),
                ..fshell_history::HistoryQuery::default()
            }));
            black_box(results.expect("queried"));
        })
    });
}

criterion_group!(
    benches,
    autocomplete_bench,
    fuzzy_matching_bench,
    history_sqlite_bench,
);
criterion_main!(benches);
