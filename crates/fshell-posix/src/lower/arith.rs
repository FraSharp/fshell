// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Structured arithmetic for a POSIX arithmetic body.
//!
//! Brush leaves an arithmetic body as text; bash parses it after expanding any
//! `$` inside it. Bodies without an expansion are parsed here into the IR's
//! operator tree.

use fshell_core::Span;
use fshell_ir::{Arith, ArithBinary, ArithPlace, ArithUnary, IncDecOp};

use super::word::WordMode;
use super::{LowerError, Lowerer};

/// Parse a body, or defer it when bash first has to expand a `$` in it.
///
/// A body the source parser accepted but this parser cannot structure is also
/// deferred: the IR keeps the text and the runtime arithmetic parser reports
/// the same error bash would.
pub(super) fn lower(lowerer: &Lowerer, body: &str, span: &Span) -> Result<Arith, LowerError> {
    if !body.contains(['$', '`'])
        && let Ok(expression) = parse(body)
    {
        return Ok(expression);
    }
    Ok(Arith::Deferred(lowerer.word_text(
        body,
        None,
        span,
        WordMode::Arithmetic,
    )?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Number(i64),
    Name(String),
    Operator(&'static str),
}

/// Parse an arithmetic body that contains no `$` or backquote expansion.
pub(super) fn parse(body: &str) -> Result<Arith, String> {
    let tokens = tokenize(body)?;
    let mut parser = Parser { tokens, at: 0 };
    let expression = parser.comma()?;
    if parser.at != parser.tokens.len() {
        return Err(format!("unexpected arithmetic token in {body:?}"));
    }
    Ok(expression)
}

fn tokenize(body: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<(usize, char)> = body.char_indices().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let (start, character) = chars[at];
        if character.is_whitespace() {
            at += 1;
            continue;
        }
        if character.is_ascii_digit() {
            let mut end = at;
            while let Some(&(_, next)) = chars.get(end) {
                if next.is_ascii_alphanumeric() || matches!(next, '#' | '@' | '_') {
                    end += 1;
                } else {
                    break;
                }
            }
            let finish = chars.get(end).map_or(body.len(), |&(index, _)| index);
            tokens.push(Token::Number(number(&body[start..finish])?));
            at = end;
            continue;
        }
        if character.is_ascii_alphabetic() || character == '_' {
            let mut end = at;
            while let Some(&(_, next)) = chars.get(end) {
                if next.is_ascii_alphanumeric() || next == '_' {
                    end += 1;
                } else {
                    break;
                }
            }
            let finish = chars.get(end).map_or(body.len(), |&(index, _)| index);
            tokens.push(Token::Name(body[start..finish].to_string()));
            at = end;
            continue;
        }
        let rest = &body[start..];
        let operator = [
            "<<=", ">>=", "**=", "++", "--", "&&", "||", "<<", ">>", "<=", ">=", "==", "!=", "+=",
            "-=", "*=", "/=", "%=", "&=", "^=", "|=", "**", "?", ":", ",", "(", ")", "[", "]", "~",
            "!", "+", "-", "*", "/", "%", "<", ">", "=", "&", "^", "|",
        ]
        .into_iter()
        .find(|operator| rest.starts_with(operator))
        .ok_or_else(|| format!("unsupported arithmetic character {character:?}"))?;
        tokens.push(Token::Operator(operator));
        at += operator.chars().count();
    }
    Ok(tokens)
}

fn number(text: &str) -> Result<i64, String> {
    if let Some((base, digits)) = text.split_once('#') {
        let base: u32 = base
            .parse()
            .map_err(|_| format!("invalid arithmetic base in {text:?}"))?;
        if !(2..=64).contains(&base) {
            return Err(format!("arithmetic base out of range in {text:?}"));
        }
        let mut value: i64 = 0;
        for character in digits.chars() {
            let digit = character
                .to_digit(base)
                .ok_or_else(|| format!("invalid digit in {text:?}"))?;
            value = value
                .checked_mul(i64::from(base))
                .and_then(|value| value.checked_add(i64::from(digit)))
                .ok_or_else(|| format!("arithmetic literal overflows in {text:?}"))?;
        }
        return Ok(value);
    }
    if let Some(digits) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return i64::from_str_radix(digits, 16)
            .map_err(|_| format!("invalid hexadecimal literal {text:?}"));
    }
    if text.len() > 1 && text.starts_with('0') {
        return i64::from_str_radix(&text[1..], 8)
            .map_err(|_| format!("invalid octal literal {text:?}"));
    }
    text.parse()
        .map_err(|_| format!("invalid arithmetic literal {text:?}"))
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn eat(&mut self, operator: &str) -> bool {
        if self.peek_operator() == Some(operator) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn peek_operator(&self) -> Option<&'static str> {
        match self.tokens.get(self.at) {
            Some(Token::Operator(operator)) => Some(operator),
            Some(Token::Number(_) | Token::Name(_)) | None => None,
        }
    }

    fn expect(&mut self, operator: &str) -> Result<(), String> {
        if self.eat(operator) {
            Ok(())
        } else {
            Err(format!("expected arithmetic operator {operator:?}"))
        }
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        if token.is_some() {
            self.at += 1;
        }
        token
    }

    fn comma(&mut self) -> Result<Arith, String> {
        let mut expression = self.assignment()?;
        while self.eat(",") {
            expression = Arith::Binary {
                op: ArithBinary::Comma,
                lhs: Box::new(expression),
                rhs: Box::new(self.assignment()?),
            };
        }
        Ok(expression)
    }

    fn assignment(&mut self) -> Result<Arith, String> {
        let left = self.conditional()?;
        let Some(operator) = self.peek_operator() else {
            return Ok(left);
        };
        if operator == "=" {
            self.at += 1;
            let target = place(left)?;
            let value = Box::new(self.assignment()?);
            return Ok(Arith::Assign { target, value });
        }
        let compound = [
            ("+=", ArithBinary::Add),
            ("-=", ArithBinary::Subtract),
            ("*=", ArithBinary::Multiply),
            ("/=", ArithBinary::Divide),
            ("%=", ArithBinary::Remainder),
            ("<<=", ArithBinary::ShiftLeft),
            (">>=", ArithBinary::ShiftRight),
            ("&=", ArithBinary::BitAnd),
            ("^=", ArithBinary::BitXor),
            ("|=", ArithBinary::BitOr),
            ("**=", ArithBinary::Power),
        ]
        .into_iter()
        .find(|(candidate, _)| *candidate == operator);
        let Some((_, binary)) = compound else {
            return Ok(left);
        };
        self.at += 1;
        let target = place(left)?;
        let value = Box::new(self.assignment()?);
        Ok(Arith::OpAssign {
            op: binary,
            target,
            value,
        })
    }

    fn conditional(&mut self) -> Result<Arith, String> {
        let condition = self.logical_or()?;
        if !self.eat("?") {
            return Ok(condition);
        }
        let then = self.comma()?;
        self.expect(":")?;
        let other = self.conditional()?;
        Ok(Arith::Ternary {
            cond: Box::new(condition),
            then: Box::new(then),
            other: Box::new(other),
        })
    }

    fn logical_or(&mut self) -> Result<Arith, String> {
        let mut expression = self.logical_and()?;
        while self.eat("||") {
            expression = binary(ArithBinary::LogicalOr, expression, self.logical_and()?);
        }
        Ok(expression)
    }

    fn logical_and(&mut self) -> Result<Arith, String> {
        let mut expression = self.bitwise_or()?;
        while self.eat("&&") {
            expression = binary(ArithBinary::LogicalAnd, expression, self.bitwise_or()?);
        }
        Ok(expression)
    }

    fn bitwise_or(&mut self) -> Result<Arith, String> {
        let mut expression = self.bitwise_xor()?;
        while self.eat("|") {
            expression = binary(ArithBinary::BitOr, expression, self.bitwise_xor()?);
        }
        Ok(expression)
    }

    fn bitwise_xor(&mut self) -> Result<Arith, String> {
        let mut expression = self.bitwise_and()?;
        while self.eat("^") {
            expression = binary(ArithBinary::BitXor, expression, self.bitwise_and()?);
        }
        Ok(expression)
    }

    fn bitwise_and(&mut self) -> Result<Arith, String> {
        let mut expression = self.equality()?;
        while self.eat("&") {
            expression = binary(ArithBinary::BitAnd, expression, self.equality()?);
        }
        Ok(expression)
    }

    fn equality(&mut self) -> Result<Arith, String> {
        let mut expression = self.relational()?;
        loop {
            if self.eat("==") {
                expression = binary(ArithBinary::Equal, expression, self.relational()?);
            } else if self.eat("!=") {
                expression = binary(ArithBinary::NotEqual, expression, self.relational()?);
            } else {
                return Ok(expression);
            }
        }
    }

    fn relational(&mut self) -> Result<Arith, String> {
        let mut expression = self.shift()?;
        loop {
            if self.eat("<=") {
                expression = binary(ArithBinary::LessThanOrEqual, expression, self.shift()?);
            } else if self.eat(">=") {
                expression = binary(ArithBinary::GreaterThanOrEqual, expression, self.shift()?);
            } else if self.eat("<") {
                expression = binary(ArithBinary::LessThan, expression, self.shift()?);
            } else if self.eat(">") {
                expression = binary(ArithBinary::GreaterThan, expression, self.shift()?);
            } else {
                return Ok(expression);
            }
        }
    }

    fn shift(&mut self) -> Result<Arith, String> {
        let mut expression = self.additive()?;
        loop {
            if self.eat("<<") {
                expression = binary(ArithBinary::ShiftLeft, expression, self.additive()?);
            } else if self.eat(">>") {
                expression = binary(ArithBinary::ShiftRight, expression, self.additive()?);
            } else {
                return Ok(expression);
            }
        }
    }

    fn additive(&mut self) -> Result<Arith, String> {
        let mut expression = self.multiplicative()?;
        loop {
            if self.eat("+") {
                expression = binary(ArithBinary::Add, expression, self.multiplicative()?);
            } else if self.eat("-") {
                expression = binary(ArithBinary::Subtract, expression, self.multiplicative()?);
            } else {
                return Ok(expression);
            }
        }
    }

    fn multiplicative(&mut self) -> Result<Arith, String> {
        let mut expression = self.unary()?;
        loop {
            if self.eat("*") {
                expression = binary(ArithBinary::Multiply, expression, self.unary()?);
            } else if self.eat("/") {
                expression = binary(ArithBinary::Divide, expression, self.unary()?);
            } else if self.eat("%") {
                expression = binary(ArithBinary::Remainder, expression, self.unary()?);
            } else {
                return Ok(expression);
            }
        }
    }

    fn power(&mut self) -> Result<Arith, String> {
        let expression = self.postfix()?;
        if self.eat("**") {
            return Ok(binary(ArithBinary::Power, expression, self.unary()?));
        }
        Ok(expression)
    }

    fn unary(&mut self) -> Result<Arith, String> {
        for (operator, unary) in [
            ("+", ArithUnary::Plus),
            ("-", ArithUnary::Minus),
            ("~", ArithUnary::BitNot),
            ("!", ArithUnary::LogicalNot),
        ] {
            if self.eat(operator) {
                return Ok(Arith::Unary {
                    op: unary,
                    operand: Box::new(self.unary()?),
                });
            }
        }
        for (operator, op) in [("++", IncDecOp::Increment), ("--", IncDecOp::Decrement)] {
            if self.eat(operator) {
                return Ok(Arith::IncDec {
                    op,
                    target: place(self.unary()?)?,
                    prefix: true,
                });
            }
        }
        self.power()
    }

    fn postfix(&mut self) -> Result<Arith, String> {
        let mut expression = self.primary()?;
        loop {
            if self.eat("++") {
                expression = Arith::IncDec {
                    op: IncDecOp::Increment,
                    target: place(expression)?,
                    prefix: false,
                };
            } else if self.eat("--") {
                expression = Arith::IncDec {
                    op: IncDecOp::Decrement,
                    target: place(expression)?,
                    prefix: false,
                };
            } else {
                return Ok(expression);
            }
        }
    }

    fn primary(&mut self) -> Result<Arith, String> {
        match self.next() {
            Some(Token::Number(value)) => Ok(Arith::Literal(value)),
            Some(Token::Name(name)) => {
                if !self.eat("[") {
                    return Ok(Arith::Place(ArithPlace::Variable(name)));
                }
                let index = self.comma()?;
                self.expect("]")?;
                Ok(Arith::Place(ArithPlace::Element {
                    name,
                    index: Box::new(index),
                }))
            }
            Some(Token::Operator("(")) => {
                let expression = self.comma()?;
                self.expect(")")?;
                Ok(expression)
            }
            token => Err(format!("unexpected arithmetic token {token:?}")),
        }
    }
}

fn binary(op: ArithBinary, lhs: Arith, rhs: Arith) -> Arith {
    Arith::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    }
}

fn place(expression: Arith) -> Result<ArithPlace, String> {
    match expression {
        Arith::Place(place) => Ok(place),
        other => Err(format!("arithmetic target is not assignable: {other:?}")),
    }
}
