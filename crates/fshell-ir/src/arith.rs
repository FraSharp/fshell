// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::word::Word;
use serde::{Deserialize, Serialize};

/// A bash arithmetic expression.
///
/// Bash expands an arithmetic body before parsing it, so a body with a
/// `$`-expansion or a command substitution in it has no operator tree until
/// run time: it is [`Arith::Deferred`], and only a body with no expansion is
/// structured here.
///
/// The source parser records no location inside an arithmetic body, so these
/// nodes carry none: the construct holding the expression — a
/// [`Stmt::Arith`](crate::Stmt::Arith), an arithmetic `for`, a parameter
/// expansion — carries the span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Arith {
    /// An integer literal.
    Literal(i64),
    /// A variable or array element read.
    Place(ArithPlace),
    /// A prefix operator applied to one operand.
    Unary { op: ArithUnary, operand: Box<Arith> },
    /// A binary operator applied to two operands.
    Binary {
        op: ArithBinary,
        lhs: Box<Arith>,
        rhs: Box<Arith>,
    },
    /// `cond ? then : other`.
    Ternary {
        cond: Box<Arith>,
        then: Box<Arith>,
        other: Box<Arith>,
    },
    /// `target = value`.
    Assign {
        target: ArithPlace,
        value: Box<Arith>,
    },
    /// `target op= value`, such as `+=` or `<<=`.
    OpAssign {
        op: ArithBinary,
        target: ArithPlace,
        value: Box<Arith>,
    },
    /// `++x` and `x++`, `--x` and `x--`.
    IncDec {
        op: IncDecOp,
        target: ArithPlace,
        /// True for the prefix form, whose value is the result; the postfix
        /// form's value is the operand before the change.
        prefix: bool,
    },
    /// A body with a `$`-expansion or a command substitution in it: bash
    /// expands it to text and parses that text, so the operator tree only
    /// exists at run time.
    Deferred(Word),
}

/// A variable or array element: a value to read and a target to assign.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ArithPlace {
    /// `x`.
    Variable(String),
    /// `name[index]`; the index is itself arithmetic.
    Element { name: String, index: Box<Arith> },
}

/// A prefix arithmetic operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArithUnary {
    /// `+x`.
    Plus,
    /// `-x`.
    Minus,
    /// `~x`: bitwise complement.
    BitNot,
    /// `!x`: logical not.
    LogicalNot,
}

/// A binary arithmetic operator, in bash's spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArithBinary {
    /// `**`: exponentiation.
    Power,
    /// `*`.
    Multiply,
    /// `/`.
    Divide,
    /// `%`.
    Remainder,
    /// `,`: evaluate both sides, yield the right one.
    Comma,
    /// `+`.
    Add,
    /// `-`.
    Subtract,
    /// `<<`.
    ShiftLeft,
    /// `>>`.
    ShiftRight,
    /// `<`.
    LessThan,
    /// `<=`.
    LessThanOrEqual,
    /// `>`.
    GreaterThan,
    /// `>=`.
    GreaterThanOrEqual,
    /// `==`.
    Equal,
    /// `!=`.
    NotEqual,
    /// `&`.
    BitAnd,
    /// `^`.
    BitXor,
    /// `|`.
    BitOr,
    /// `&&`.
    LogicalAnd,
    /// `||`.
    LogicalOr,
}

/// Whether an increment or a decrement was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IncDecOp {
    /// `++`.
    Increment,
    /// `--`.
    Decrement,
}
