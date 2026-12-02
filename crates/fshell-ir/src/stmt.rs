// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::arith::Arith;
use crate::expr::Expr;
use crate::program::{AndOr, Command, Pipeline};
use crate::redir::Redir;
use crate::test::TestExpr;
use crate::word::Word;
use fshell_core::{Param, Span, TypeConstraint};
use serde::{Deserialize, Serialize};

/// A statement.
///
/// The source location lives in each variant: matching a node to report
/// against it never needs a side table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Stmt {
    /// A pipeline: stages joined by `|`.
    Pipeline(Pipeline),
    /// Pipelines joined by `&&` and `||`: the first always runs, and each
    /// later one runs only when the status so far lets it.
    AndOr {
        first: Pipeline,
        /// The guarded pipelines, in source order.
        rest: Vec<AndOr>,
        span: Span,
    },
    /// Native `name = value`.
    Assign {
        /// The variable to rebind.
        name: String,
        /// The new value.
        value: Word,
        span: Span,
    },
    /// Native `let name: T = value`.
    Let {
        name: String,
        ty: Option<TypeConstraint>,
        value: Expr,
        span: Span,
    },
    /// `if cond; then … elif … else … fi`.
    If {
        cond: Condition,
        then_body: Vec<Stmt>,
        /// The `elif` and `else` clauses, in source order; the last alone may
        /// have no condition.
        elses: Vec<ElseClause>,
        span: Span,
    },
    /// `while cond; do … done`.
    While {
        cond: Condition,
        body: Vec<Stmt>,
        span: Span,
    },
    /// `until cond; do … done`.
    Until {
        cond: Condition,
        body: Vec<Stmt>,
        span: Span,
    },
    /// `for name in words; do … done`.
    For {
        var: String,
        iter: ForIter,
        body: Vec<Stmt>,
        span: Span,
    },
    /// `for (( init; cond; update )); do … done`.
    ArithFor {
        init: Option<Arith>,
        cond: Option<Arith>,
        update: Option<Arith>,
        body: Vec<Stmt>,
        span: Span,
    },
    /// `(( expr ))`: succeeds when the expression is not zero.
    Arith { expr: Arith, span: Span },
    /// `[[ expr ]]`: succeeds when the extended test holds.
    Test { expr: TestExpr, span: Span },
    /// `{ …; }`: the statements run in the current shell, unlike a
    /// [`Stmt::Subshell`].
    Group { body: Vec<Stmt>, span: Span },
    /// `( … )`: a fork point.
    Subshell { body: Vec<Stmt>, span: Span },
    /// POSIX `case`; native `match` lowers here too.
    Case {
        subject: Word,
        arms: Vec<CaseArm>,
        span: Span,
    },
    /// `name() compound-command` and `function name compound-command`.
    FnDef {
        name: String,
        params: Vec<Param>,
        /// The body compound command, normally a [`Stmt::Group`] or a
        /// [`Stmt::Subshell`].
        body: Box<Stmt>,
        /// Redirections written after the body, applied when the function
        /// runs.
        redirects: Vec<Redir>,
        span: Span,
    },
    /// `coproc [NAME] command`: run the command in the background with a
    /// pipe connected to it.
    Coprocess {
        name: Option<Word>,
        body: Box<Command>,
        /// Redirections written on the body command.
        redirects: Vec<Redir>,
        span: Span,
    },
    /// `return [value]`: end the function with the status the value expands
    /// to.
    Return(Option<Expr>, Span),
    /// `break [n]`: leave the n-th enclosing loop.
    Break { count: Option<Arith>, span: Span },
    /// `continue [n]`: start the next iteration of the n-th enclosing loop.
    Continue { count: Option<Arith>, span: Span },
    /// Native `try … catch … finally`.
    Try {
        body: Vec<Stmt>,
        catch: Option<Catch>,
        finally_body: Vec<Stmt>,
        span: Span,
    },
    /// Native: run the body holding the listed capabilities.
    WithCaps {
        caps: Vec<Expr>,
        body: Vec<Stmt>,
        span: Span,
    },
    /// `stmt &`: run the statement in the background.
    Background(Box<Stmt>, Span),
    /// A statement with redirections applied for its duration.
    Redirected {
        inner: Box<Stmt>,
        redirs: Vec<Redir>,
        span: Span,
    },
    /// An expression statement; the expression's value is the statement's.
    Expr(Expr, Span),
}

/// What an `if`, `while` or `until` tests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Condition {
    /// A statement list tested by exit status: it holds when its last
    /// statement succeeds.
    Status(Vec<Stmt>),
    /// A value tested for truth, as native `if x > 1` does.
    Value(Expr),
}

/// One `elif` or `else` clause of an [`Stmt::If`].
///
/// The clause's location is its condition's start through its body's end; the
/// source parser records no location for the keyword itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElseClause {
    /// The `elif` condition; `None` for a plain `else`.
    pub cond: Option<Condition>,
    /// The statements the clause runs.
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// What a `for` statement iterates over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ForIter {
    /// One iteration per word: `for i in a b`.
    Words(Vec<Word>),
    /// `for i; do` with no `in`: one iteration per positional parameter.
    Positional,
    /// One iteration per value the expression yields: `for n in [1, 2]`.
    Expr(Expr),
}

/// One arm of a `case` or `match`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseArm {
    /// The arm's pattern words. Which characters are pattern syntax follows
    /// each fragment's quoting; a lowerer compiles them for matching.
    pub patterns: Vec<Word>,
    /// The statements run when an arm matches.
    pub body: Vec<Stmt>,
    /// What happens after the body runs.
    pub terminator: CaseTerminator,
    pub span: Span,
}

/// What a case arm does after its body runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaseTerminator {
    /// `;;`: end the case.
    Break,
    /// `;&`: run the next arm's body without testing its patterns.
    FallThrough,
    /// `;;&`: keep testing the remaining arms' patterns.
    Continue,
}

/// The `catch` half of a `try`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Catch {
    /// The name the diagnostic record is bound to inside the body.
    pub var: String,
    /// Catch command failures as well as engine failures.
    pub status: bool,
    /// The statements run when the body fails.
    pub body: Vec<Stmt>,
    pub span: Span,
}
