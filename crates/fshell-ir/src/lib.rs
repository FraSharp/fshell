// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The lowered shell program: the one syntax tree the evaluator runs.
//!
//! Each frontend parses its own syntax and lowers it into these types; nothing
//! downstream keeps the source AST. A [`Word`] carries the semantics — field
//! splitting, globbing and tilde expansion — that its source's quoting gives
//! it, so a word behaves the same whichever parser produced it. Every node
//! carries a [`Span`](fshell_core::Span), or, for a redirection whose parser
//! recorded no location, a recorded reason. [`Plan`] carries the capabilities
//! a program needs before its first side effect.
//!
//! The crate is pure data. It depends on `fshell-core` for the span, value and
//! syntax types both sides already share, and on `serde` to carry a program
//! to a child process.

mod plan;
mod program;
mod redir;
mod word;

pub use plan::{CapAction, Plan, Requirement};
pub use program::{CaseArm, Catch, Command, Expr, ForIter, Pipeline, Program, Stage, Stmt};
pub use redir::{Descriptor, FileMode, Redir, RedirKind};
pub use word::{SplitMode, TildeMode, Word, WordPart};

/// Format of the serialized payload built from these types, such as the one a
/// child process restores. There is no stability promise: a payload whose
/// format differs is refused rather than misread.
pub const PAYLOAD_VERSION: u32 = 1;
