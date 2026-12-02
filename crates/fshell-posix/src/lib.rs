// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![allow(clippy::result_large_err)]

//! `fshell-posix` — Polyglot POSIX compatibility engine for fshell.
//!
//! Provides a dedicated POSIX parsing, expansion, and evaluation frontend that
//! shares the unified `fshell-engine` runtime (dual-stream PipelinePayload,
//! Env, capabilities, diagnostics).
//!
//! Phases per POSIX-COMPATIBILITY-DESIGN.md:
//!   1 — brush-parser AST
//!   2 — dual-stream (owned by fshell-engine::PipelinePayload::Bytes)
//!   3 — 4-phase word expansion (IFS splitting, glob, arith, cmdsubst)
//!   4 — evaluator + builtins (test, ., eval, export, ...)
//!   5 — source bridge replacement
//!   6 — compliance tests

/// Shell arithmetic lives in the engine, shared with the native frontend.
pub use fshell_engine::arithmetic;
mod alias;
pub mod bridge;
pub mod child;
pub mod eval;
mod eval_config;
pub mod expand;
pub mod lower;
pub mod parser;
mod positional;
pub mod posix_builtins;
mod redirect;
pub mod syntax;

pub use arithmetic::eval_arithmetic_expr;
pub use eval::{EvalConfig, PosixExit, eval_source, eval_source_capture, eval_source_stream};
pub use expand::{ExpansionConfig, expand_word, split_ifs};
pub use lower::LowerError;
pub use parser::{ParsedScript, PosixSyntax, classify_posix, parse_posix_script};

/// POSIX shell exit status — 0 success, non-zero failure, 127 not found, 126 not executable.
pub type ExitCode = i32;

/// Install the POSIX engine into `fshell-engine`.
///
/// Registers the evaluation handler, the syntax classifier and the analyser,
/// so the engine's unified front-end can fall back to POSIX, decide
/// continuation state and tell an editor what a POSIX line holds. Idempotent; call once per process (the binary and the test harness
/// both do).
pub fn install_engine_hooks() {
    fshell_engine::register_posix_handler(
        |source: std::sync::Arc<fshell_core::span::SourceFile>,
         args: Vec<String>,
         env: fshell_engine::Env,
         capture: bool| async move {
            let parsed = parser::parse_posix_source(source)?;
            let cfg = EvalConfig {
                positional: args,
                ..Default::default()
            };
            // The shell is not leaving here: a line at the prompt or an
            // `sh { }` block runs, and `trap … EXIT` waits for the shell's exit.
            eval_source_stream(&parsed, &env, &cfg, capture).await
        },
    );
    fshell_engine::traps::register_posix_runner(eval::run_trap_action);
    fshell_engine::register_posix_classifier(|input: &str| match classify_posix(input) {
        PosixSyntax::Complete => fshell_engine::PosixSyntax::Complete,
        PosixSyntax::Incomplete => fshell_engine::PosixSyntax::Incomplete,
        PosixSyntax::Invalid => fshell_engine::PosixSyntax::Invalid,
    });
    fshell_engine::register_posix_analyser(syntax::analyse);
}
