//! Properties that hold for any input: neither parser panics, `sort` orders
//! and `filter` keeps exactly what its predicate admits, integer addition is
//! exact, and a value survives its JSON encoding.

use fshell_core::{FxIndexMap, Parser, Stmt, Val};
use fshell_engine::{Env, eval_expr};
use proptest::prelude::*;
use ustr::ustr;

/// Evaluate the one expression statement `source` in a fresh shell, after
/// binding `items`. A shell and its evaluation need more stack than a test
/// thread has, so both run on a thread of their own.
fn evaluate(source: &str, items: Option<Val>) -> Result<Val, String> {
    let stmts = Parser::new(source)
        .parse_statements()
        .map_err(|error| format!("{source}: {error}"))?;
    let Some(Stmt::Expr(expr)) = stmts.first().map(Stmt::unpack) else {
        return Err(format!("{source} is not an expression"));
    };
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn_scoped(scope, || {
                let env = Env::for_command();
                fshell_builtins::init(&env);
                if let Some(items) = items {
                    env.vars.write().insert("items".into(), items);
                }
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())?
                    .block_on(eval_expr(expr, &env))
                    .map_err(|error| format!("{source}: {error}"))
            })
            .map_err(|error| error.to_string())?
            .join()
            .map_err(|_| format!("{source}: evaluation panicked"))?
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 200,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_native_parser_returns_for_any_text(text in "\\PC*") {
        let _ = Parser::new(&text).parse_statements();
    }

    #[test]
    fn the_posix_parser_returns_for_any_text(text in "\\PC*") {
        let _ = fshell_posix::parser::parse_posix_script(&text);
    }

    #[test]
    fn integer_addition_is_exact(a in -10_000i64..10_000, b in -10_000i64..10_000) {
        prop_assert_eq!(evaluate(&format!("{a} + ({b})"), None), Ok(Val::Int(a + b)));
    }

    #[test]
    fn sort_orders_its_input(numbers in prop::collection::vec(-1000i64..1000, 0..50)) {
        let items = Val::List(numbers.iter().copied().map(Val::Int).collect());
        let mut expected = numbers.clone();
        expected.sort();
        prop_assert_eq!(
            evaluate("$items | sort", Some(items)),
            Ok(Val::List(expected.into_iter().map(Val::Int).collect()))
        );
    }

    #[test]
    fn filter_keeps_exactly_what_its_predicate_admits(
        numbers in prop::collection::vec(-1000i64..1000, 0..50),
        threshold in -500i64..500,
    ) {
        let record = |value: i64| {
            let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            map.insert(ustr("val"), Val::Int(value));
            Val::Map(map)
        };
        let items = Val::List(numbers.iter().copied().map(record).collect());
        let expected: Vec<Val> = numbers
            .iter()
            .copied()
            .filter(|value| *value > threshold)
            .map(record)
            .collect();
        prop_assert_eq!(
            evaluate(&format!("$items | filter val > ({threshold})"), Some(items)),
            Ok(Val::List(expected))
        );
    }

    #[test]
    fn a_value_survives_its_json_encoding(n in any::<i64>(), text in "\\PC*", flag in any::<bool>()) {
        let original = Val::List(vec![Val::Int(n), Val::String(text), Val::Bool(flag)]);
        let encoded = serde_json::to_string(&original).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let decoded: Val = serde_json::from_str(&encoded).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(original, decoded);
    }
}
