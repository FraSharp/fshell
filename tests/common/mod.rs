//! Shared test utilities, RAII isolation guards, and assertions for fshell test suites.
//!
//! Declared once in `tests/integration.rs`; test modules import it with
//! `use crate::common;` and use `common::*`.

#![allow(clippy::await_holding_lock, unused_imports, dead_code)]

pub mod assertions;
pub mod context;
pub mod fixture_runner;
pub mod fixtures;
pub mod guard;
pub mod semantic_fixtures;
pub mod subprocess;
pub mod syntax;

// Re-export everything test files need.
pub use assertions::*;
pub use context::TestContext;
pub use fixture_runner::{FixtureSpec, FixtureSuite};
pub use fixtures::*;
pub use guard::{CwdGuard, EnvVarGuard, ProcessLockGuard};
pub use semantic_fixtures::SemanticCase;
pub use subprocess::{FshCmd, FshOutput};
pub use syntax::{pipeline_tree, statements_tree};

pub use fshell_core::{FxIndexMap, Parser, Stmt, Val, remove_var, set_var};
pub use fshell_engine::{
    EngineError, Env, PipelinePayload, eval_expr, eval_stmt, execute_pipeline, load_config_script,
};
pub use indexmap::IndexMap;
pub use ustr::ustr;
// `#[macro_export]` places these at the crate root; re-export them so test
// modules get them from `use common::*` like every other helper.
pub use crate::{assert_val_bool, assert_val_eq, assert_val_int, assert_val_str};

/// Create an `Env` configured for testing: sandbox off, frecency DB isolated,
/// FSH_TEST_ENV set, all builtins and bridge initialised.
pub fn setup_test_env() -> Env {
    let z_db_path = std::env::temp_dir().join(format!("fsh_z_test_{}.json", std::process::id()));
    set_var("FSH_Z_DB_PATH", &z_db_path.to_string_lossy());
    set_var("FSH_TEST_ENV", "1");
    // Background jobs spawn a child `fsh`; point them at the real binary rather
    // than the test runner (see `fshell_engine::exe::resolve_exe`).
    set_var("FSH_BINARY_PATH", env!("CARGO_BIN_EXE_fsh"));

    let env = Env::new();
    {
        let mut opts = env.options.write();
        opts.sandbox_mode = "off".to_string();
    }
    fshell_builtins::init(&env);
    fshell_bridge::init(&env);
    fshell_posix::install_engine_hooks();
    env
}

/// Parse a single expression statement and evaluate, returning the result `Val`.
///
/// Panics if the script does not contain exactly one `Stmt::Expr`.
pub async fn eval_script(script: &str, env: &Env) -> Val {
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    assert_eq!(stmts.len(), 1, "expected exactly one statement");
    match stmts[0].unpack() {
        Stmt::Expr(expr) => eval_expr(expr, env).await.unwrap(),
        other => panic!("expected Expr statement, got {other:?}"),
    }
}

/// Parse and execute a multi-statement script, then return the value of `var`.
pub async fn get_var(script: &str, var: &str, env: &Env) -> Option<Val> {
    let mut parser = Parser::new(script);
    let stmts = parser.parse_statements().unwrap();
    for stmt in &stmts {
        eval_stmt(stmt, env, false).await.unwrap();
    }
    let vars = env.vars.read();
    vars.get(var).cloned()
}
