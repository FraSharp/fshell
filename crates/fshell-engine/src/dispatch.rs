// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Command-name ownership for the compatibility-first router.
//!
//! A command that the shell grammar can express is normally a shell command,
//! but fsh-specific commands (`intent`, `config`, `json`, …) are not utilities
//! on PATH. If a command word names a registered fsh builtin or function and
//! is not a shell builtin or standard utility, the native engine owns the
//! input.

use crate::Env;
use fshell_core::ast::{Expr, Pipeline, PipelineStage, Stmt, StringPart};

/// Names that belong to the shell engine even though fsh registers a builtin
/// with the same name.
const SHELL_COMMANDS: &[&str] = &[
    ".",
    "[",
    "alias",
    "bg",
    "break",
    "builtin",
    "cat",
    "cd",
    "command",
    "continue",
    "declare",
    "diff",
    "echo",
    "eval",
    "exec",
    "exit",
    "export",
    "false",
    "fg",
    "getopts",
    "grep",
    "hash",
    "head",
    "jobs",
    "kill",
    "let",
    "local",
    "ls",
    "mapfile",
    "mkdir",
    "printf",
    "pwd",
    "read",
    "readarray",
    "readonly",
    "return",
    "set",
    "shift",
    "shopt",
    "sleep",
    "sort",
    "source",
    "tail",
    "test",
    "times",
    "touch",
    "trap",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "uniq",
    "unset",
    "wait",
    "which",
    "env",
    "ps",
];

/// Whether `name` is a shell-owned command or utility.
fn is_shell_command(name: &str) -> bool {
    SHELL_COMMANDS.contains(&name)
}

/// Whether the router hands this command word to the native engine: an fsh
/// builtin or function that is not also a shell command or standard utility.
///
/// `type` and `command -v` consult this so the answer they give about a name is
/// the engine that would actually run it.
pub fn is_native_command(name: &str, env: &Env) -> bool {
    if is_shell_command(name) {
        return false;
    }
    env.fns.read().contains_key(name)
        || env.get_builtin(name).is_some()
        || env.get_async_builtin(name).is_some()
}

/// Whether any command reachable from `stmts` is native-owned.
pub fn uses_native_command(stmts: &[Stmt], env: &Env) -> bool {
    stmts.iter().any(|stmt| stmt_uses_native_command(stmt, env))
}

fn stmt_uses_native_command(stmt: &Stmt, env: &Env) -> bool {
    match stmt.unpack() {
        Stmt::And(lhs, rhs) | Stmt::Or(lhs, rhs) => {
            stmt_uses_native_command(lhs, env) || stmt_uses_native_command(rhs, env)
        }
        Stmt::Background(inner) => stmt_uses_native_command(inner, env),
        Stmt::Expr(expr) => expr_uses_native_command(expr, env),
        Stmt::Local {
            expr: Some(expr), ..
        }
        | Stmt::Let { expr, .. }
        | Stmt::Assign { expr, .. }
        | Stmt::Update { expr, .. }
        | Stmt::Source { path: expr, .. }
        | Stmt::Return(expr) => expr_uses_native_command(expr, env),
        Stmt::Exit(Some(expr)) => expr_uses_native_command(expr, env),
        Stmt::While { condition, body } => {
            expr_uses_native_command(condition, env)
                || body.iter().any(|stmt| stmt_uses_native_command(stmt, env))
        }
        Stmt::For { iter, body, .. } => {
            expr_uses_native_command(iter, env)
                || body.iter().any(|stmt| stmt_uses_native_command(stmt, env))
        }
        Stmt::FnDef { body, .. }
        | Stmt::Unsafe { body }
        | Stmt::ReactiveCellEvery { body, .. }
        | Stmt::Every { body, .. } => body.iter().any(|stmt| stmt_uses_native_command(stmt, env)),
        Stmt::TryCatch {
            try_body,
            catch,
            finally_body,
        } => try_body
            .iter()
            .chain(catch.iter().flat_map(|catch| catch.body.iter()))
            .chain(finally_body.iter().flat_map(|body| body.iter()))
            .any(|stmt| stmt_uses_native_command(stmt, env)),
        Stmt::Match { expr, arms } => {
            expr_uses_native_command(expr, env)
                || arms.iter().any(|arm| {
                    arm.body
                        .iter()
                        .any(|stmt| stmt_uses_native_command(stmt, env))
                })
        }
        Stmt::WithCaps { caps, body } => {
            caps.iter().any(|expr| expr_uses_native_command(expr, env))
                || body.iter().any(|stmt| stmt_uses_native_command(stmt, env))
        }
        Stmt::ReactiveCell { pipeline, .. } => pipeline_uses_native_command(pipeline, env),
        Stmt::On { handler, .. } => match handler {
            fshell_core::ast::OnHandler::Block(body) => {
                body.iter().any(|stmt| stmt_uses_native_command(stmt, env))
            }
            fshell_core::ast::OnHandler::FunctionName(_) => false,
        },
        Stmt::Break
        | Stmt::Continue
        | Stmt::Comment(_)
        | Stmt::PosixBlock { .. }
        | Stmt::Local { expr: None, .. }
        | Stmt::Exit(None) => false,
        Stmt::Spanned { .. } => false,
    }
}

fn expr_uses_native_command(expr: &Expr, env: &Env) -> bool {
    match expr.unpack() {
        Expr::Pipeline(pipeline) | Expr::InlinePipeline(pipeline) => {
            pipeline_uses_native_command(pipeline, env)
        }
        Expr::ProcessSubst { pipeline, .. } => pipeline_uses_native_command(pipeline, env),
        Expr::Substitution(stmts) => uses_native_command(stmts, env),
        Expr::String(parts) | Expr::MultiLineString { parts, .. } => parts.iter().any(|part| {
            matches!(part, StringPart::Expr { expr, .. } if expr_uses_native_command(expr, env))
        }),
        Expr::List(items) => items.iter().any(|item| expr_uses_native_command(item, env)),
        Expr::Map(entries) => entries
            .iter()
            .any(|(_, value)| expr_uses_native_command(value, env)),
        Expr::BinaryOp { lhs, rhs, .. } => {
            expr_uses_native_command(lhs, env) || expr_uses_native_command(rhs, env)
        }
        Expr::Not(inner)
        | Expr::Neg(inner)
        | Expr::MemberAccess { expr: inner, .. }
        | Expr::ArithmeticExpansion(inner) => expr_uses_native_command(inner, env),
        Expr::If {
            condition,
            then_body,
            else_body,
        } => {
            expr_uses_native_command(condition, env)
                || then_body
                    .iter()
                    .any(|stmt| stmt_uses_native_command(stmt, env))
                || else_body.as_ref().is_some_and(|body| {
                    body.iter()
                        .any(|stmt| stmt_uses_native_command(stmt, env))
                })
        }
        Expr::Null
        | Expr::Bool(_)
        | Expr::Int(_)
        | Expr::Range(_)
        | Expr::Float(_)
        | Expr::Ident(_)
        | Expr::Variable(_)
        | Expr::VarWithModifier { .. }
        | Expr::AnsiCQuote(_)
        | Expr::RawMultiLineString(_) => false,
        Expr::Spanned { .. } => false,
    }
}

fn pipeline_uses_native_command(pipeline: &Pipeline, env: &Env) -> bool {
    pipeline.stages.iter().any(|stage| match stage {
        PipelineStage::CommandCall {
            name,
            args,
            env: inline,
            ..
        } => {
            is_native_command(name, env)
                || inline
                    .iter()
                    .any(|(_, value)| expr_uses_native_command(value, env))
                || args.iter().any(|arg| expr_uses_native_command(arg, env))
        }
        PipelineStage::Filter { condition } => expr_uses_native_command(condition, env),
        PipelineStage::Map { projections } => projections
            .iter()
            .any(|projection| expr_uses_native_command(projection, env)),
        PipelineStage::Mark { pattern } => expr_uses_native_command(pattern, env),
        PipelineStage::Limit { amount } => expr_uses_native_command(amount, env),
        PipelineStage::Traverse { edge_label } => expr_uses_native_command(edge_label, env),
        PipelineStage::Write { path, .. } | PipelineStage::Read { path } => {
            expr_uses_native_command(path, env)
        }
        PipelineStage::HereString { content } => expr_uses_native_command(content, env),
        PipelineStage::Heredoc { .. }
        | PipelineStage::Sort { .. }
        | PipelineStage::Count
        | PipelineStage::BoundaryOperator { .. }
        | PipelineStage::Hash { .. }
        | PipelineStage::FdRedirect { .. } => false,
    })
}
