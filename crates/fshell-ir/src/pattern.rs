// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::stmt::Stmt;
use fshell_core::Span;
use serde::{Deserialize, Serialize};

/// A structural pattern in a native `match` arm.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MatchPattern {
    /// `_`: matches anything and binds nothing.
    Wildcard(Span),
    /// A bare identifier, matching anything and binding the value to it.
    Bind { name: String, span: Span },
    /// A literal value.
    Literal { literal: LiteralPattern, span: Span },
    /// `{ field: pattern, …, }`: a map whose named fields match.
    Map {
        fields: Vec<MatchField>,
        /// `..`: allow fields the pattern does not name.
        rest: bool,
        span: Span,
    },
}

/// One named field of a [`MatchPattern::Map`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchField {
    pub name: String,
    /// The field name's extent.
    pub span: Span,
    pub pattern: MatchPattern,
}

/// The literal forms a native match pattern can compare against.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LiteralPattern {
    Null(Span),
    Bool(bool, Span),
    Int(i64, Span),
    Float(f64, Span),
    String(String, Span),
}

/// One arm of a native `match`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchArm {
    pub pattern: MatchPattern,
    pub body: Vec<Stmt>,
    /// The arm's extent, from its pattern through its body.
    pub span: Span,
}
