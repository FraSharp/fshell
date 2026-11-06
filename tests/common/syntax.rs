//! Syntax trees compared by shape: the `Spanned` wrappers the parser adds
//! record where text was, which a rewrite of the same program may change.

use fshell_core::{Expr, Pipeline, Stmt};
use serde_json::Value;

/// A statement list as data, without its `Spanned` wrappers.
pub fn statements_tree(stmts: &[Stmt]) -> Value {
    unspanned(serde_json::to_value(stmts).expect("the syntax tree serializes"))
}

/// A pipeline statement as data, without its `Spanned` wrappers.
pub fn pipeline_tree(pipeline: &Pipeline) -> Value {
    statements_tree(&[Stmt::Expr(Expr::Pipeline(pipeline.clone()))])
}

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
