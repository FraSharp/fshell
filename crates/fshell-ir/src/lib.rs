// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The lowered shell program: the one syntax tree the evaluator runs.
//!
//! Each frontend parses its own syntax and lowers it into these types; nothing
//! downstream keeps the source AST. A [`Word`] carries the semantics — field
//! splitting, globbing and tilde expansion — that its source's quoting gives
//! it, so a word behaves the same whichever parser produced it. Every node
//! carries a [`Span`](fshell_core::Span), or says why it has none: a
//! redirection whose parser recorded no location records the recovery
//! failure, and an arithmetic or extended-test subexpression has none because
//! the source parser records none. [`Plan`] carries the capabilities a
//! program needs before its first side effect.
//!
//! The tree covers everything either frontend can write. From the POSIX and
//! bash grammar: and-or lists and compound commands as statements (so
//! `{ …; } | cat` is a pipeline stage), `[[ … ]]` tests with their predicates,
//! the whole parameter expansion operator set, `$"…"` translation, process
//! substitution, every redirection form, and arithmetic with bash's operator
//! set and its parse-after-expansion rule. From the native grammar: list and
//! map values, structural `match`, `if` and inline pipelines as expressions,
//! reactive cells, stage keywords, and the native statement forms.
//!
//! The crate is pure data. It depends on `fshell-core` for the span, value and
//! syntax types both sides already share, and on `serde` to carry a program
//! to a child process.

mod arith;
mod expr;
mod param;
mod pattern;
mod plan;
mod program;
mod redir;
mod stage;
mod stmt;
mod test;
mod word;

pub mod lower;

pub use arith::{Arith, ArithBinary, ArithPlace, ArithUnary, IncDecOp};
pub use expr::{Expr, VarModifier};
pub use param::{CaseMode, ParamExpansion, ParamName, ParamOp, ReplaceMode, TransformOp};
pub use pattern::{LiteralPattern, MatchArm, MatchField, MatchPattern};
pub use plan::{CapAction, Plan, Requirement};
pub use program::{
    AndOr, AndOrOp, Argument, ArrayElement, AssignValue, Assignment, AssignmentTarget, Command,
    Pipeline, Program, SimpleCommand, Stage, Timed,
};
pub use redir::{Descriptor, DupDirection, FileMode, Redir, RedirKind};
pub use stage::StageOp;
pub use stmt::{CaseArm, CaseTerminator, Catch, Condition, ElseClause, ForIter, OnHandler, Stmt};
pub use test::{BinaryPredicate, TestExpr, UnaryPredicate};
pub use word::{SplitMode, Tilde, TildeMode, Word, WordPart};

/// Format of the serialized payload built from these types, such as the one a
/// child process restores. There is no stability promise: a payload whose
/// format differs is refused rather than misread.
///
/// Version 2 added the POSIX and bash node families and the remaining native
/// ones; version 1 knew only the subset the native frontend needed.
pub const PAYLOAD_VERSION: u32 = 2;
