// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::arith::Arith;
use crate::param::ParamExpansion;
use crate::program::Pipeline;
use crate::stmt::Stmt;
use crate::word::Word;
use fshell_core::{BinOp, IntRange, ProcessSubstDirection, Span, Val};
use serde::{Deserialize, Serialize};

/// An expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    /// A value known at lowering time.
    Value(Val, Span),
    /// A variable read.
    Var { name: String, span: Span },
    /// A bare identifier: its variable's value when one is defined, otherwise
    /// the identifier itself as text.
    Ident { name: String, span: Span },
    /// An expansion-bearing word; the word's properties decide whether its
    /// result splits or globs.
    Word(Word),
    /// `[a, b]`.
    List { elements: Vec<Expr>, span: Span },
    /// `{ key: value }`.
    Map {
        entries: Vec<(String, Expr)>,
        span: Span,
    },
    /// `{start..end[..step]}`, as an iterable value.
    Range { range: IntRange, span: Span },
    /// A binary operator applied to two values.
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    /// `!expr`.
    Not(Box<Expr>, Span),
    /// `-expr`.
    Neg(Box<Expr>, Span),
    /// `expr.member`: a field read.
    Member {
        expr: Box<Expr>,
        member: String,
        span: Span,
    },
    /// A pipeline whose captured output is the value.
    Pipeline(Pipeline),
    /// `$| … |`: an inline pipeline, always evaluated by collecting its output.
    InlinePipeline(Pipeline),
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
    /// `${name:modifier}`: the native variable-with-modifier expression.
    VarWithModifier {
        name: String,
        modifier: VarModifier,
        span: Span,
    },
    /// `$(( … ))`: a POSIX arithmetic expression.
    Arith(Box<Arith>, Span),
    /// Native `$(( … ))`: the body is a native expression whose arithmetic
    /// value is the result.
    ArithExpansion(Box<Expr>, Span),
    /// The condition, the value when it holds, and the value otherwise.
    Cond(Box<Expr>, Box<Expr>, Box<Expr>, Span),
    /// Native `if condition { … } else { … }`, usable as an expression.
    If {
        condition: Box<Expr>,
        then_body: Vec<Stmt>,
        else_body: Option<Vec<Stmt>>,
        span: Span,
    },
}

/// The modifier half of the native `${name:modifier}` expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VarModifier {
    /// `:t`: the final path component.
    Tail,
    /// `:h`: everything before the final path component.
    Head,
    /// `:r`: the path without its extension.
    Root,
    /// `:e`: the final path component's extension.
    Extension,
    /// `:-`: the default when unset or empty.
    Default(Box<Expr>),
    /// `:=`: assign the default when unset or empty.
    AssignDefault(Box<Expr>),
    /// `:?`: fail when unset or empty.
    ErrorIfUnset(Box<Expr>),
    /// `:+`: the alternative when set and non-empty.
    Alternate(Box<Expr>),
    /// `:offset` or `:offset:length`, in characters.
    Substring { offset: i64, length: Option<u64> },
    /// `#`: remove the shortest matching prefix.
    ShortestPrefix(Box<Expr>),
    /// `##`: remove the longest matching prefix.
    LongestPrefix(Box<Expr>),
    /// `%`: remove the shortest matching suffix.
    ShortestSuffix(Box<Expr>),
    /// `%%`: remove the longest matching suffix.
    LongestSuffix(Box<Expr>),
    /// `/pattern/replacement`: replace the first or every occurrence.
    Replace {
        pattern: Box<Expr>,
        replacement: Box<Expr>,
        global: bool,
    },
    /// `${#name}`: the value's length.
    StringLength,
    /// `:u`: uppercase the value.
    Upper,
    /// `:l`: lowercase the value.
    Lower,
}
