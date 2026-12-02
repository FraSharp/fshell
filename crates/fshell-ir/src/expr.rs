// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::arith::Arith;
use crate::param::ParamExpansion;
use crate::program::Pipeline;
use crate::stmt::Stmt;
use crate::word::Word;
use fshell_core::{BinOp, ProcessSubstDirection, Span, Val};
use serde::{Deserialize, Serialize};

/// An expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    /// A value known at lowering time.
    Value(Val, Span),
    /// A variable read.
    Var { name: String, span: Span },
    /// An expansion-bearing word; the word's properties decide whether its
    /// result splits or globs.
    Word(Word),
    /// A binary operator applied to two values.
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    /// `!expr`.
    Not(Box<Expr>, Span),
    /// `expr.member`: a field read.
    Member {
        expr: Box<Expr>,
        member: String,
        span: Span,
    },
    /// A pipeline whose captured output is the value.
    Pipeline(Pipeline),
    /// `$( … )`: a statement list whose captured output is the value.
    Subst { body: Vec<Stmt>, span: Span },
    /// `<( … )` and `>( … )`: the path of a channel the shell connects to
    /// the body's output or input. Valid wherever a word expands and as a
    /// redirection's path.
    ProcSub {
        direction: ProcessSubstDirection,
        body: Vec<Stmt>,
        span: Span,
    },
    /// `$name`, `${name}`, `$@` and every other parameter expansion.
    Param(Box<ParamExpansion>),
    /// `$(( … ))`.
    Arith(Box<Arith>, Span),
    /// The condition, the value when it holds, and the value otherwise.
    Cond(Box<Expr>, Box<Expr>, Box<Expr>, Span),
}
