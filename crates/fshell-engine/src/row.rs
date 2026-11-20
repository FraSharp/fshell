// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `filter` predicates and `map` projections, compiled once per stage to read
//! record fields in place. Only value expressions compile; anything else uses
//! the general evaluator. Operators are the evaluator's own, so both paths
//! agree on values and errors.

use crate::Env;
use crate::eval::{
    eval_binop, member_access_dispatch, negate, regex_matches, resolve_ident_value, val_to_bool,
    with_diagnostic_span,
};
use fshell_core::diagnostic::Diagnostic;
use fshell_core::{BinOp, Expr, FxIndexMap, StringPart, Val};
use ustr::Ustr;

pub(crate) type Record = FxIndexMap<Ustr, Val>;

#[derive(Debug)]
pub(crate) enum RowExpr {
    Value(Val),
    /// A bare name: the record's field when it has one, otherwise whatever the
    /// name means in the stage's enclosing scope.
    Name {
        key: Ustr,
    },
    /// A record field, `null` when the record does not hold it.
    Field {
        key: Ustr,
    },
    Not(Box<RowExpr>),
    Neg(Box<RowExpr>),
    Binary {
        op: BinOp,
        lhs: Box<RowExpr>,
        rhs: Box<RowExpr>,
    },
    Member {
        expr: Box<RowExpr>,
        member: String,
    },
    /// `subject ~ "literal"`: the pattern compiled with the expression.
    Matches {
        subject: Box<RowExpr>,
        pattern: regex::Regex,
    },
    /// Errors from `expr` are located at `span` unless they already are.
    Located {
        expr: Box<RowExpr>,
        span: Option<fshell_core::span::Span>,
    },
}

impl RowExpr {
    pub(crate) fn compile(expr: &Expr) -> Option<Self> {
        Some(match expr {
            Expr::Spanned { expr, span } => RowExpr::Located {
                expr: Box::new(Self::compile(expr)?),
                span: Some(span.clone()),
            },
            Expr::Null => RowExpr::Value(Val::Null),
            Expr::Bool(b) => RowExpr::Value(Val::Bool(*b)),
            Expr::Int(i) => RowExpr::Value(Val::Int(*i)),
            Expr::Float(f) => RowExpr::Value(Val::Float(*f)),
            Expr::String(parts) => RowExpr::Value(Val::String(StringPart::literal_text(parts)?)),
            Expr::Ident(name) => RowExpr::Name {
                key: Ustr::from(name),
            },
            Expr::Not(inner) => RowExpr::Not(Box::new(Self::compile(inner)?)),
            Expr::Neg(inner) => RowExpr::Neg(Box::new(Self::compile(inner)?)),
            Expr::BinaryOp { op, lhs, rhs, .. } => {
                let lhs = Box::new(Self::compile(lhs)?);
                let rhs = Self::compile(rhs)?;
                // An invalid literal pattern stays an operator, so it fails
                // per record with the evaluator's error.
                if *op == BinOp::ReMatch
                    && let RowExpr::Value(pattern) = rhs.unlocated()
                    && let Ok(pattern) = regex::Regex::new(&pattern.to_text())
                {
                    return Some(RowExpr::Matches {
                        subject: lhs,
                        pattern,
                    });
                }
                RowExpr::Binary {
                    op: *op,
                    lhs,
                    rhs: Box::new(rhs),
                }
            }
            Expr::MemberAccess { expr, member } => RowExpr::Member {
                expr: Box::new(Self::compile(expr)?),
                member: member.clone(),
            },
            _ => return None,
        })
    }

    /// A `map` projection: a bare name, alone or at the root of a dotted
    /// path, is a field of the record and never a word or a variable.
    pub(crate) fn compile_projection(expr: &Expr) -> Option<Self> {
        match expr {
            Expr::Spanned { expr, span } => Some(RowExpr::Located {
                expr: Box::new(Self::compile_projection(expr)?),
                span: Some(span.clone()),
            }),
            Expr::Ident(name) => Some(RowExpr::Field {
                key: Ustr::from(name),
            }),
            Expr::MemberAccess { expr, member } => Some(RowExpr::Member {
                expr: Box::new(Self::compile_projection(expr)?),
                member: member.clone(),
            }),
            _ => Self::compile(expr),
        }
    }

    /// The expression under any location wrappers.
    fn unlocated(&self) -> &RowExpr {
        match self {
            RowExpr::Located { expr, .. } => expr.unlocated(),
            other => other,
        }
    }

    /// Evaluate against `record`. `scope` is the stage's enclosing
    /// environment, consulted for a name the record does not hold.
    pub(crate) fn eval(&self, record: &Record, scope: &Env) -> Result<Val, Diagnostic> {
        match self {
            RowExpr::Value(val) => Ok(val.clone()),
            RowExpr::Name { key } => Ok(match record.get(key) {
                Some(val) => val.clone(),
                None => resolve_ident_value(key.as_str(), scope),
            }),
            RowExpr::Field { key } => Ok(record.get(key).cloned().unwrap_or(Val::Null)),
            RowExpr::Not(inner) => Ok(Val::Bool(!val_to_bool(&inner.eval(record, scope)?)?)),
            RowExpr::Neg(inner) => negate(inner.eval(record, scope)?),
            RowExpr::Binary { op, lhs, rhs } => {
                let l = lhs.eval(record, scope)?;
                if matches!(op, BinOp::And | BinOp::Or) {
                    let b = val_to_bool(&l)?;
                    if *op == BinOp::And && !b {
                        return Ok(Val::Bool(false));
                    }
                    if *op == BinOp::Or && b {
                        return Ok(Val::Bool(true));
                    }
                }
                eval_binop(*op, l, rhs.eval(record, scope)?)
            }
            RowExpr::Member { expr, member } => {
                member_access_dispatch(expr.eval(record, scope)?, member)
            }
            RowExpr::Matches { subject, pattern } => {
                Ok(regex_matches(&subject.eval(record, scope)?, pattern))
            }
            RowExpr::Located { expr, span } => expr
                .eval(record, scope)
                .map_err(|err| with_diagnostic_span(err, span.clone())),
        }
    }
}
