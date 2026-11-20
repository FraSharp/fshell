// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A read-only traversal of the native AST.
//!
//! An implementation overrides the methods for the nodes it cares about and
//! calls the matching `walk_*` function to keep descending. Every node a
//! statement can reach is visited, so an analysis built on [`Visit`] cannot
//! miss a construct added to the AST later: the walk functions match
//! exhaustively and stop compiling until the new node is handled here.

use crate::ast::{Expr, OnHandler, Pipeline, PipelineStage, Stmt, StringPart};

pub trait Visit {
    fn visit_stmt(&mut self, stmt: &Stmt) {
        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        walk_expr(self, expr);
    }

    fn visit_pipeline(&mut self, pipeline: &Pipeline) {
        walk_pipeline(self, pipeline);
    }

    fn visit_stage(&mut self, stage: &PipelineStage) {
        walk_stage(self, stage);
    }
}

pub fn walk_stmts<V: Visit + ?Sized>(visitor: &mut V, stmts: &[Stmt]) {
    for stmt in stmts {
        visitor.visit_stmt(stmt);
    }
}

pub fn walk_stmt<V: Visit + ?Sized>(visitor: &mut V, stmt: &Stmt) {
    match stmt {
        Stmt::Local { expr, .. } | Stmt::Exit(expr) => {
            if let Some(expr) = expr {
                visitor.visit_expr(expr);
            }
        }
        Stmt::Let { expr, .. }
        | Stmt::Assign { expr, .. }
        | Stmt::Update { expr, .. }
        | Stmt::Source { path: expr, .. }
        | Stmt::Return(expr)
        | Stmt::Expr(expr) => visitor.visit_expr(expr),
        Stmt::While { condition, body } => {
            visitor.visit_expr(condition);
            walk_stmts(visitor, body);
        }
        Stmt::For { iter, body, .. } => {
            visitor.visit_expr(iter);
            walk_stmts(visitor, body);
        }
        Stmt::FnDef { body, .. }
        | Stmt::Unsafe { body }
        | Stmt::ReactiveCellEvery { body, .. }
        | Stmt::Every { body, .. }
        | Stmt::On {
            handler: OnHandler::Block(body),
            ..
        } => walk_stmts(visitor, body),
        Stmt::TryCatch {
            try_body,
            catch,
            finally_body,
        } => {
            walk_stmts(visitor, try_body);
            if let Some(catch) = catch {
                walk_stmts(visitor, &catch.body);
            }
            if let Some(finally_body) = finally_body {
                walk_stmts(visitor, finally_body);
            }
        }
        Stmt::Match { expr, arms } => {
            visitor.visit_expr(expr);
            for arm in arms {
                walk_stmts(visitor, &arm.body);
            }
        }
        Stmt::WithCaps { caps, body } => {
            for cap in caps {
                visitor.visit_expr(cap);
            }
            walk_stmts(visitor, body);
        }
        Stmt::ReactiveCell { pipeline, .. } => visitor.visit_pipeline(pipeline),
        Stmt::Background(inner) | Stmt::Spanned { stmt: inner, .. } => visitor.visit_stmt(inner),
        Stmt::And(left, right) | Stmt::Or(left, right) => {
            visitor.visit_stmt(left);
            visitor.visit_stmt(right);
        }
        Stmt::Break
        | Stmt::Continue
        | Stmt::Comment(_)
        | Stmt::On {
            handler: OnHandler::FunctionName(_),
            ..
        }
        | Stmt::PosixBlock { .. } => {}
    }
}

pub fn walk_expr<V: Visit + ?Sized>(visitor: &mut V, expr: &Expr) {
    match expr {
        Expr::String(parts) | Expr::MultiLineString { parts } => {
            for part in parts {
                if let StringPart::Expr { expr, .. } = part {
                    visitor.visit_expr(expr);
                }
            }
        }
        Expr::List(items) => {
            for item in items {
                visitor.visit_expr(item);
            }
        }
        Expr::Map(pairs) => {
            for (_, value) in pairs {
                visitor.visit_expr(value);
            }
        }
        Expr::BinaryOp { lhs, rhs, .. } => {
            visitor.visit_expr(lhs);
            visitor.visit_expr(rhs);
        }
        Expr::Not(inner)
        | Expr::Neg(inner)
        | Expr::MemberAccess { expr: inner, .. }
        | Expr::ArithmeticExpansion(inner)
        | Expr::Spanned { expr: inner, .. } => visitor.visit_expr(inner),
        Expr::Pipeline(pipeline)
        | Expr::InlinePipeline(pipeline)
        | Expr::ProcessSubst { pipeline, .. } => visitor.visit_pipeline(pipeline),
        Expr::Substitution(stmts) => walk_stmts(visitor, stmts),
        Expr::If {
            condition,
            then_body,
            else_body,
        } => {
            visitor.visit_expr(condition);
            walk_stmts(visitor, then_body);
            if let Some(body) = else_body {
                walk_stmts(visitor, body);
            }
        }
        Expr::Null
        | Expr::Bool(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::Ident(_)
        | Expr::Range(_)
        | Expr::Variable(_)
        | Expr::VarWithModifier { .. }
        | Expr::AnsiCQuote(_)
        | Expr::RawMultiLineString(_) => {}
    }
}

pub fn walk_pipeline<V: Visit + ?Sized>(visitor: &mut V, pipeline: &Pipeline) {
    for stage in &pipeline.stages {
        visitor.visit_stage(stage);
    }
}

pub fn walk_stage<V: Visit + ?Sized>(visitor: &mut V, stage: &PipelineStage) {
    match stage {
        PipelineStage::CommandCall { args, env, .. } => {
            for arg in args {
                visitor.visit_expr(arg);
            }
            for (_, value) in env {
                visitor.visit_expr(value);
            }
        }
        PipelineStage::Filter { condition } => visitor.visit_expr(condition),
        PipelineStage::Map { projections } => {
            for projection in projections {
                visitor.visit_expr(projection);
            }
        }
        PipelineStage::Mark { pattern: expr }
        | PipelineStage::Limit { amount: expr }
        | PipelineStage::Traverse { edge_label: expr }
        | PipelineStage::Write { path: expr, .. }
        | PipelineStage::Read { path: expr }
        | PipelineStage::Heredoc { content: expr, .. }
        | PipelineStage::HereString { content: expr } => visitor.visit_expr(expr),
        PipelineStage::Sort { .. }
        | PipelineStage::Count
        | PipelineStage::BoundaryOperator { .. }
        | PipelineStage::FdRedirect { .. }
        | PipelineStage::Hash { .. } => {}
    }
}
