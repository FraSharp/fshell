// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Shell arithmetic: the one evaluator for `$(( … ))`, `(( … ))` and
//! arithmetic operands, shared by the native and POSIX engines so the two can
//! never disagree about what an expression means.

use crate::Env;
use fshell_core::Val;
use std::cell::Cell;

/// Bounds re-entrant arithmetic evaluation. A variable whose value names
/// another variable (or itself) makes `resolve_var` recurse through
/// `eval_arithmetic_expr`; without a limit `x=x; echo $((x))` recurses until
/// the stack overflows. Shells report an error at this depth instead.
const MAX_ARITHMETIC_RECURSION: u32 = 100;

thread_local! {
    static ARITHMETIC_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct ArithmeticRecursionGuard;

impl ArithmeticRecursionGuard {
    fn enter() -> Result<Self, String> {
        ARITHMETIC_DEPTH.with(|depth| {
            let next = depth.get().saturating_add(1);
            if next > MAX_ARITHMETIC_RECURSION {
                Err("arithmetic expression recursion level exceeded".to_string())
            } else {
                depth.set(next);
                Ok(ArithmeticRecursionGuard)
            }
        })
    }
}

impl Drop for ArithmeticRecursionGuard {
    fn drop(&mut self) {
        ARITHMETIC_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// Evaluate a POSIX shell arithmetic expression against an Env.
/// Supports integers, variables from `env.vars`, standard C operators with correct
/// precedence, ternary `? :`, comma operator, and assignment operators.
pub fn eval_arithmetic_expr(expr: &str, env: &Env) -> Result<i64, String> {
    Arithmetic::parse(expr)?.eval(env)
}

/// A parsed arithmetic expression, evaluated as often as needed.
///
/// Parsing is separate from evaluation so text that is fixed in a program is
/// parsed once, and so `&&`, `||` and `? :` evaluate only the operands that
/// decide the result, as POSIX requires: `$((1 || x++))` leaves `x` alone.
#[derive(Debug, Clone, PartialEq)]
pub struct Arithmetic(Node);

impl Arithmetic {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parser = ArithParser {
            tokens: tokenize(text)?,
            pos: 0,
        };
        let node = parser.parse_comma()?;
        if parser.pos < parser.tokens.len() {
            return Err(format!(
                "Unexpected token at end of arithmetic expression: {:?}",
                parser.tokens[parser.pos]
            ));
        }
        Ok(Arithmetic(node))
    }

    pub fn eval(&self, env: &Env) -> Result<i64, String> {
        let _guard = ArithmeticRecursionGuard::enter()?;
        eval_node(&self.0, env)
    }
}

pub fn to_engine_error(error: String) -> crate::EngineError {
    if error.contains("Division by zero") || error.contains("Modulo by zero") {
        crate::EngineError::DivisionByZero { span: None }
    } else {
        crate::EngineError::Generic {
            message: format!("arithmetic error: {error}"),
            span: None,
        }
    }
}

/// A shell variable, or else an inherited environment variable.
fn lookup_var(env: &Env, name: &str) -> Option<Val> {
    let vars = env.vars.read();
    if let Some(val) = vars.get(name) {
        return Some(val.clone());
    }
    match vars.get("env") {
        Some(Val::Map(environment)) => environment.get(&ustr::ustr(name)).cloned(),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(i64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Power,            // **
    Ampersand,        // &
    Pipe,             // |
    Caret,            // ^
    Tilde,            // ~
    Bang,             // !
    ShiftLeft,        // <<
    ShiftRight,       // >>
    Less,             // <
    LessEqual,        // <=
    Greater,          // >
    GreaterEqual,     // >=
    EqualEqual,       // ==
    NotEqual,         // !=
    LogicalAnd,       // &&
    LogicalOr,        // ||
    Question,         // ?
    Colon,            // :
    Assign,           // =
    PlusAssign,       // +=
    MinusAssign,      // -=
    StarAssign,       // *=
    SlashAssign,      // /=
    PercentAssign,    // %=
    ShiftLeftAssign,  // <<=
    ShiftRightAssign, // >>=
    AmpAssign,        // &=
    CaretAssign,      // ^=
    PipeAssign,       // |=
    Increment,        // ++
    Decrement,        // --
    LParen,           // (
    RParen,           // )
    Comma,            // ,
}

fn tokenize(s: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }

        // Numbers: decimal, hex (0x...), octal (0...)
        if c.is_ascii_digit() {
            let start = i;
            if c == '0' && i + 1 < chars.len() && (chars[i + 1] == 'x' || chars[i + 1] == 'X') {
                i += 2;
                while i < chars.len() && chars[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let hex_str: String = chars[start + 2..i].iter().collect();
                let val = i64::from_str_radix(&hex_str, 16)
                    .map_err(|e| format!("Invalid hex number: {e}"))?;
                tokens.push(Token::Number(val));
                continue;
            } else {
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '#') {
                    i += 1;
                }
                let num_str: String = chars[start..i].iter().collect();
                if let Some((base_s, val_s)) = num_str.split_once('#') {
                    let base = base_s
                        .parse::<u32>()
                        .map_err(|e| format!("Invalid base: {e}"))?;
                    if !(2..=36).contains(&base) {
                        return Err(format!("Base must be between 2 and 36, got {base}"));
                    }
                    let val = i64::from_str_radix(val_s, base)
                        .map_err(|e| format!("Invalid number in base {base}: {e}"))?;
                    tokens.push(Token::Number(val));
                    continue;
                }
                let val = if num_str.starts_with('0')
                    && num_str.len() > 1
                    && num_str.chars().all(|c| ('0'..='7').contains(&c))
                {
                    i64::from_str_radix(&num_str, 8)
                        .map_err(|e| format!("Invalid octal number {num_str}: {e}"))?
                } else {
                    num_str
                        .parse::<i64>()
                        .map_err(|e| format!("Invalid integer {num_str}: {e}"))?
                };
                tokens.push(Token::Number(val));
                continue;
            }
        }

        // Identifiers / variable names (including $var or ${var})
        if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            if c == '$' {
                i += 1;
                if i < chars.len() && chars[i] == '{' {
                    i += 1;
                    let id_start = i;
                    while i < chars.len() && chars[i] != '}' {
                        i += 1;
                    }
                    let ident: String = chars[id_start..i].iter().collect();
                    if i < chars.len() && chars[i] == '}' {
                        i += 1;
                    }
                    tokens.push(Token::Ident(ident));
                    continue;
                }
            }
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let mut ident: String = chars[start..i].iter().collect();
            if ident.starts_with('$') {
                ident.remove(0);
            }
            tokens.push(Token::Ident(ident));
            continue;
        }

        // Multi-character operators
        let rem = &chars[i..];
        if rem.starts_with(&['<', '<', '=']) {
            tokens.push(Token::ShiftLeftAssign);
            i += 3;
        } else if rem.starts_with(&['>', '>', '=']) {
            tokens.push(Token::ShiftRightAssign);
            i += 3;
        } else if rem.starts_with(&['*', '*']) {
            tokens.push(Token::Power);
            i += 2;
        } else if rem.starts_with(&['+', '+']) {
            tokens.push(Token::Increment);
            i += 2;
        } else if rem.starts_with(&['-', '-']) {
            tokens.push(Token::Decrement);
            i += 2;
        } else if rem.starts_with(&['+', '=']) {
            tokens.push(Token::PlusAssign);
            i += 2;
        } else if rem.starts_with(&['-', '=']) {
            tokens.push(Token::MinusAssign);
            i += 2;
        } else if rem.starts_with(&['*', '=']) {
            tokens.push(Token::StarAssign);
            i += 2;
        } else if rem.starts_with(&['/', '=']) {
            tokens.push(Token::SlashAssign);
            i += 2;
        } else if rem.starts_with(&['%', '=']) {
            tokens.push(Token::PercentAssign);
            i += 2;
        } else if rem.starts_with(&['&', '=']) {
            tokens.push(Token::AmpAssign);
            i += 2;
        } else if rem.starts_with(&['^', '=']) {
            tokens.push(Token::CaretAssign);
            i += 2;
        } else if rem.starts_with(&['|', '=']) {
            tokens.push(Token::PipeAssign);
            i += 2;
        } else if rem.starts_with(&['<', '<']) {
            tokens.push(Token::ShiftLeft);
            i += 2;
        } else if rem.starts_with(&['>', '>']) {
            tokens.push(Token::ShiftRight);
            i += 2;
        } else if rem.starts_with(&['<', '=']) {
            tokens.push(Token::LessEqual);
            i += 2;
        } else if rem.starts_with(&['>', '=']) {
            tokens.push(Token::GreaterEqual);
            i += 2;
        } else if rem.starts_with(&['=', '=']) {
            tokens.push(Token::EqualEqual);
            i += 2;
        } else if rem.starts_with(&['!', '=']) {
            tokens.push(Token::NotEqual);
            i += 2;
        } else if rem.starts_with(&['&', '&']) {
            tokens.push(Token::LogicalAnd);
            i += 2;
        } else if rem.starts_with(&['|', '|']) {
            tokens.push(Token::LogicalOr);
            i += 2;
        } else {
            // Single character tokens
            match c {
                '+' => tokens.push(Token::Plus),
                '-' => tokens.push(Token::Minus),
                '*' => tokens.push(Token::Star),
                '/' => tokens.push(Token::Slash),
                '%' => tokens.push(Token::Percent),
                '&' => tokens.push(Token::Ampersand),
                '|' => tokens.push(Token::Pipe),
                '^' => tokens.push(Token::Caret),
                '~' => tokens.push(Token::Tilde),
                '!' => tokens.push(Token::Bang),
                '<' => tokens.push(Token::Less),
                '>' => tokens.push(Token::Greater),
                '=' => tokens.push(Token::Assign),
                '?' => tokens.push(Token::Question),
                ':' => tokens.push(Token::Colon),
                '(' => tokens.push(Token::LParen),
                ')' => tokens.push(Token::RParen),
                ',' => tokens.push(Token::Comma),
                _ => {
                    return Err(format!(
                        "Unexpected character in arithmetic expression: '{c}'"
                    ));
                }
            }
            i += 1;
        }
    }

    Ok(tokens)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Binary {
    BitOr,
    BitXor,
    BitAnd,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Unary {
    Neg,
    BitNot,
    Not,
}

/// What an assignment does with the variable's current value and the
/// right-hand side; `None` is plain `=`.
type AssignOp = Option<Binary>;

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Number(i64),
    Var(String),
    Unary(Unary, Box<Node>),
    Binary(Binary, Box<Node>, Box<Node>),
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    Conditional(Box<Node>, Box<Node>, Box<Node>),
    Comma(Box<Node>, Box<Node>),
    Assign(String, AssignOp, Box<Node>),
    /// `++x` / `--x`: add `delta`, yield the new value.
    PreStep(String, i64),
    /// `x++` / `x--`: add `delta`, yield the old value.
    PostStep(String, i64),
}

fn resolve_var(env: &Env, name: &str) -> Result<i64, String> {
    let value = match env.local_vars.as_ref().and_then(|locals| locals.get(name)) {
        Some(value) => Some(value),
        None => lookup_var(env, name),
    };
    let Some(value) = value else {
        return Ok(0);
    };
    let text = match value {
        Val::Int(i) => return Ok(i),
        Val::Float(f) => return Ok(f as i64),
        other => other.to_text(),
    };
    if let Ok(n) = text.trim().parse::<i64>() {
        return Ok(n);
    }
    // A value that is itself an expression is evaluated as one.
    if text.is_empty() {
        Ok(0)
    } else {
        eval_arithmetic_expr(&text, env)
    }
}

/// An assignment sets the shell variable; whether it is exported is the
/// variable's own attribute, not the arithmetic's business.
fn set_var(env: &Env, name: &str, value: i64) {
    env.set_shell_var(name, Val::Int(value));
}

fn apply(op: Binary, left: i64, right: i64) -> Result<i64, String> {
    let truth = |b: bool| if b { 1 } else { 0 };
    Ok(match op {
        Binary::BitOr => left | right,
        Binary::BitXor => left ^ right,
        Binary::BitAnd => left & right,
        Binary::Eq => truth(left == right),
        Binary::Ne => truth(left != right),
        Binary::Lt => truth(left < right),
        Binary::Le => truth(left <= right),
        Binary::Gt => truth(left > right),
        Binary::Ge => truth(left >= right),
        Binary::Shl => left.wrapping_shl(right.max(0) as u32),
        Binary::Shr => left.wrapping_shr(right.max(0) as u32),
        Binary::Add => left.wrapping_add(right),
        Binary::Sub => left.wrapping_sub(right),
        Binary::Mul => left.wrapping_mul(right),
        Binary::Div => {
            if right == 0 {
                return Err("Division by zero in arithmetic expression".to_string());
            }
            left.wrapping_div(right)
        }
        Binary::Rem => {
            if right == 0 {
                return Err("Modulo by zero in arithmetic expression".to_string());
            }
            left.wrapping_rem(right)
        }
        Binary::Pow => {
            if right < 0 {
                0
            } else {
                left.wrapping_pow(right as u32)
            }
        }
    })
}

fn eval_node(node: &Node, env: &Env) -> Result<i64, String> {
    let truth = |b: bool| if b { 1 } else { 0 };
    Ok(match node {
        Node::Number(n) => *n,
        Node::Var(name) => resolve_var(env, name)?,
        Node::Unary(op, inner) => {
            let v = eval_node(inner, env)?;
            match op {
                Unary::Neg => v.wrapping_neg(),
                Unary::BitNot => !v,
                Unary::Not => truth(v == 0),
            }
        }
        Node::Binary(op, left, right) => {
            let left = eval_node(left, env)?;
            apply(*op, left, eval_node(right, env)?)?
        }
        Node::And(left, right) => truth(eval_node(left, env)? != 0 && eval_node(right, env)? != 0),
        Node::Or(left, right) => truth(eval_node(left, env)? != 0 || eval_node(right, env)? != 0),
        Node::Conditional(condition, then, otherwise) => {
            if eval_node(condition, env)? != 0 {
                eval_node(then, env)?
            } else {
                eval_node(otherwise, env)?
            }
        }
        Node::Comma(first, rest) => {
            eval_node(first, env)?;
            eval_node(rest, env)?
        }
        Node::Assign(name, op, rhs) => {
            let rhs = eval_node(rhs, env)?;
            let value = match op {
                None => rhs,
                Some(op) => apply(*op, resolve_var(env, name)?, rhs)?,
            };
            set_var(env, name, value);
            value
        }
        Node::PreStep(name, delta) => {
            let value = resolve_var(env, name)?.wrapping_add(*delta);
            set_var(env, name, value);
            value
        }
        Node::PostStep(name, delta) => {
            let value = resolve_var(env, name)?;
            set_var(env, name, value.wrapping_add(*delta));
            value
        }
    })
}

/// Recursive-descent parser over the token list, one function per precedence
/// level from the comma operator down to primaries.
struct ArithParser {
    tokens: Vec<Token>,
    pos: usize,
}

impl ArithParser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next_tok(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    /// Consume the next token if `pick` maps it to an operator.
    fn operator<T>(&mut self, pick: impl Fn(&Token) -> Option<T>) -> Option<T> {
        let op = self.peek().and_then(pick)?;
        self.pos += 1;
        Some(op)
    }

    /// One left-associative binary level.
    fn left_assoc(
        &mut self,
        operand: fn(&mut Self) -> Result<Node, String>,
        pick: fn(&Token) -> Option<Binary>,
    ) -> Result<Node, String> {
        let mut left = operand(self)?;
        while let Some(op) = self.operator(pick) {
            left = Node::Binary(op, Box::new(left), Box::new(operand(self)?));
        }
        Ok(left)
    }

    // Comma operator: expr, expr, ...
    fn parse_comma(&mut self) -> Result<Node, String> {
        let mut node = self.parse_assignment()?;
        while self.peek() == Some(&Token::Comma) {
            self.next_tok();
            node = Node::Comma(Box::new(node), Box::new(self.parse_assignment()?));
        }
        Ok(node)
    }

    // Assignment: ident = expr, ident += expr, ... (right-associative)
    fn parse_assignment(&mut self) -> Result<Node, String> {
        if let Some(Token::Ident(name)) = self.peek()
            && let Some(op) = self.tokens.get(self.pos + 1).and_then(assign_op)
        {
            let name = name.clone();
            self.pos += 2;
            let rhs = self.parse_assignment()?;
            return Ok(Node::Assign(name, op, Box::new(rhs)));
        }
        self.parse_conditional()
    }

    // Conditional: cond ? true_val : false_val
    fn parse_conditional(&mut self) -> Result<Node, String> {
        let condition = self.parse_logical_or()?;
        if self.peek() != Some(&Token::Question) {
            return Ok(condition);
        }
        self.next_tok();
        let then = self.parse_comma()?;
        if self.peek() != Some(&Token::Colon) {
            return Err("Expected ':' in ternary conditional".to_string());
        }
        self.next_tok();
        let otherwise = self.parse_conditional()?;
        Ok(Node::Conditional(
            Box::new(condition),
            Box::new(then),
            Box::new(otherwise),
        ))
    }

    fn parse_logical_or(&mut self) -> Result<Node, String> {
        let mut left = self.parse_logical_and()?;
        while self.peek() == Some(&Token::LogicalOr) {
            self.next_tok();
            left = Node::Or(Box::new(left), Box::new(self.parse_logical_and()?));
        }
        Ok(left)
    }

    fn parse_logical_and(&mut self) -> Result<Node, String> {
        let mut left = self.parse_bitwise_or()?;
        while self.peek() == Some(&Token::LogicalAnd) {
            self.next_tok();
            left = Node::And(Box::new(left), Box::new(self.parse_bitwise_or()?));
        }
        Ok(left)
    }

    fn parse_bitwise_or(&mut self) -> Result<Node, String> {
        self.left_assoc(Self::parse_bitwise_xor, |t| {
            (t == &Token::Pipe).then_some(Binary::BitOr)
        })
    }

    fn parse_bitwise_xor(&mut self) -> Result<Node, String> {
        self.left_assoc(Self::parse_bitwise_and, |t| {
            (t == &Token::Caret).then_some(Binary::BitXor)
        })
    }

    fn parse_bitwise_and(&mut self) -> Result<Node, String> {
        self.left_assoc(Self::parse_equality, |t| {
            (t == &Token::Ampersand).then_some(Binary::BitAnd)
        })
    }

    fn parse_equality(&mut self) -> Result<Node, String> {
        self.left_assoc(Self::parse_relational, |t| match t {
            Token::EqualEqual => Some(Binary::Eq),
            Token::NotEqual => Some(Binary::Ne),
            _ => None,
        })
    }

    fn parse_relational(&mut self) -> Result<Node, String> {
        self.left_assoc(Self::parse_shift, |t| match t {
            Token::Less => Some(Binary::Lt),
            Token::LessEqual => Some(Binary::Le),
            Token::Greater => Some(Binary::Gt),
            Token::GreaterEqual => Some(Binary::Ge),
            _ => None,
        })
    }

    fn parse_shift(&mut self) -> Result<Node, String> {
        self.left_assoc(Self::parse_additive, |t| match t {
            Token::ShiftLeft => Some(Binary::Shl),
            Token::ShiftRight => Some(Binary::Shr),
            _ => None,
        })
    }

    fn parse_additive(&mut self) -> Result<Node, String> {
        self.left_assoc(Self::parse_multiplicative, |t| match t {
            Token::Plus => Some(Binary::Add),
            Token::Minus => Some(Binary::Sub),
            _ => None,
        })
    }

    fn parse_multiplicative(&mut self) -> Result<Node, String> {
        self.left_assoc(Self::parse_power, |t| match t {
            Token::Star => Some(Binary::Mul),
            Token::Slash => Some(Binary::Div),
            Token::Percent => Some(Binary::Rem),
            _ => None,
        })
    }

    // Power: ** (right-associative)
    fn parse_power(&mut self) -> Result<Node, String> {
        let base = self.parse_unary()?;
        if self.peek() != Some(&Token::Power) {
            return Ok(base);
        }
        self.next_tok();
        let exponent = self.parse_power()?;
        Ok(Node::Binary(
            Binary::Pow,
            Box::new(base),
            Box::new(exponent),
        ))
    }

    // Unary: +, -, ~, !, ++x, --x
    fn parse_unary(&mut self) -> Result<Node, String> {
        let unary = |op, parser: &mut Self| -> Result<Node, String> {
            parser.next_tok();
            Ok(Node::Unary(op, Box::new(parser.parse_unary()?)))
        };
        match self.peek() {
            Some(Token::Plus) => {
                self.next_tok();
                self.parse_unary()
            }
            Some(Token::Minus) => unary(Unary::Neg, self),
            Some(Token::Tilde) => unary(Unary::BitNot, self),
            Some(Token::Bang) => unary(Unary::Not, self),
            Some(Token::Increment) => {
                self.next_tok();
                match self.next_tok() {
                    Some(Token::Ident(name)) => Ok(Node::PreStep(name, 1)),
                    _ => Err("Expected variable after prefix '++'".to_string()),
                }
            }
            Some(Token::Decrement) => {
                self.next_tok();
                match self.next_tok() {
                    Some(Token::Ident(name)) => Ok(Node::PreStep(name, -1)),
                    _ => Err("Expected variable after prefix '--'".to_string()),
                }
            }
            _ => self.parse_postfix(),
        }
    }

    // Postfix: x++, x-- on a bare name; after anything else, including a
    // parenthesized name, the operator yields the operand unchanged.
    fn parse_postfix(&mut self) -> Result<Node, String> {
        let primary = self.parse_primary()?;
        let delta = match self.peek() {
            Some(Token::Increment) => 1,
            Some(Token::Decrement) => -1,
            _ => return Ok(primary),
        };
        let bare_name = matches!(self.tokens.get(self.pos - 1), Some(Token::Ident(_)));
        self.next_tok();
        Ok(match primary {
            Node::Var(name) if bare_name => Node::PostStep(name, delta),
            other => other,
        })
    }

    // Primary: Number, Ident, ( expr )
    fn parse_primary(&mut self) -> Result<Node, String> {
        match self.next_tok() {
            Some(Token::Number(n)) => Ok(Node::Number(n)),
            Some(Token::Ident(name)) => Ok(Node::Var(name)),
            Some(Token::LParen) => {
                let inner = self.parse_comma()?;
                if self.next_tok() != Some(Token::RParen) {
                    return Err("Expected ')' to close parenthesis".to_string());
                }
                Ok(inner)
            }
            other => Err(format!("Expected arithmetic operand, got {:?}", other)),
        }
    }
}

/// The assignment a token spells, if any.
fn assign_op(token: &Token) -> Option<AssignOp> {
    Some(match token {
        Token::Assign => None,
        Token::PlusAssign => Some(Binary::Add),
        Token::MinusAssign => Some(Binary::Sub),
        Token::StarAssign => Some(Binary::Mul),
        Token::SlashAssign => Some(Binary::Div),
        Token::PercentAssign => Some(Binary::Rem),
        Token::ShiftLeftAssign => Some(Binary::Shl),
        Token::ShiftRightAssign => Some(Binary::Shr),
        Token::AmpAssign => Some(Binary::BitAnd),
        Token::CaretAssign => Some(Binary::BitXor),
        Token::PipeAssign => Some(Binary::BitOr),
        _ => return None,
    })
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_arithmetic() {
        let env = Env::for_command();
        assert_eq!(eval_arithmetic_expr("1 + 2 * 3", &env).unwrap(), 7);
        assert_eq!(eval_arithmetic_expr("(1 + 2) * 3", &env).unwrap(), 9);
        assert_eq!(eval_arithmetic_expr("10 - 4 - 2", &env).unwrap(), 4);
        assert_eq!(eval_arithmetic_expr("2 ** 3", &env).unwrap(), 8);
        assert_eq!(eval_arithmetic_expr("10 % 3", &env).unwrap(), 1);
    }

    #[test]
    fn test_variables_and_assignment() {
        let env = Env::for_command();
        env.vars.write().insert("x".to_string(), Val::Int(5));
        assert_eq!(eval_arithmetic_expr("x + 3", &env).unwrap(), 8);
        assert_eq!(eval_arithmetic_expr("$x + 3", &env).unwrap(), 8);
        assert_eq!(eval_arithmetic_expr("x = x + 1", &env).unwrap(), 6);
        assert_eq!(env.vars.read().get("x"), Some(&Val::Int(6)));
    }

    #[test]
    fn test_ternary_and_logical() {
        let env = Env::for_command();
        assert_eq!(eval_arithmetic_expr("1 ? 42 : 100", &env).unwrap(), 42);
        assert_eq!(eval_arithmetic_expr("0 ? 42 : 100", &env).unwrap(), 100);
        assert_eq!(eval_arithmetic_expr("5 > 3 && 2 < 4", &env).unwrap(), 1);
        assert_eq!(eval_arithmetic_expr("5 == 5", &env).unwrap(), 1);
        assert_eq!(eval_arithmetic_expr("5 != 5", &env).unwrap(), 0);
    }

    #[test]
    fn logical_operators_and_conditionals_evaluate_only_the_deciding_operands() {
        let env = Env::for_command();
        env.vars.write().insert("x".to_string(), Val::Int(0));
        assert_eq!(eval_arithmetic_expr("1 || (x += 1)", &env).unwrap(), 1);
        assert_eq!(eval_arithmetic_expr("0 && (x += 1)", &env).unwrap(), 0);
        assert_eq!(eval_arithmetic_expr("1 ? 7 : (x += 5)", &env).unwrap(), 7);
        assert_eq!(eval_arithmetic_expr("0 ? (x += 5) : 9", &env).unwrap(), 9);
        assert_eq!(eval_arithmetic_expr("1 || 1 / 0", &env).unwrap(), 1);
        assert_eq!(env.vars.read().get("x"), Some(&Val::Int(0)));
        assert_eq!(eval_arithmetic_expr("0 || (x += 2)", &env).unwrap(), 1);
        assert_eq!(env.vars.read().get("x"), Some(&Val::Int(2)));
    }

    #[test]
    fn steps_and_compound_assignments_update_the_variable() {
        let env = Env::for_command();
        env.vars.write().insert("i".to_string(), Val::Int(5));
        assert_eq!(eval_arithmetic_expr("i++", &env).unwrap(), 5);
        assert_eq!(eval_arithmetic_expr("++i", &env).unwrap(), 7);
        assert_eq!(eval_arithmetic_expr("-i--", &env).unwrap(), -7);
        assert_eq!(eval_arithmetic_expr("i <<= 2, i", &env).unwrap(), 24);
        assert_eq!(eval_arithmetic_expr("a = b = 3", &env).unwrap(), 3);
        assert_eq!(env.vars.read().get("a"), Some(&Val::Int(3)));
        assert_eq!(eval_arithmetic_expr("2 ** 3 ** 2", &env).unwrap(), 512);
    }

    #[test]
    fn a_parsed_expression_evaluates_again_against_current_values() {
        let env = Env::for_command();
        let step = Arithmetic::parse("n = n * 2 + 1").unwrap();
        for _ in 0..3 {
            step.eval(&env).unwrap();
        }
        assert_eq!(env.vars.read().get("n"), Some(&Val::Int(7)));
        assert!(Arithmetic::parse("1 +").is_err());
        assert!(Arithmetic::parse("(1").is_err());
    }

    #[test]
    fn test_hex_octal_base() {
        let env = Env::for_command();
        assert_eq!(eval_arithmetic_expr("0x10", &env).unwrap(), 16);
        assert_eq!(eval_arithmetic_expr("010", &env).unwrap(), 8);
        assert_eq!(eval_arithmetic_expr("2#1010", &env).unwrap(), 10);
    }

    #[test]
    fn test_self_referential_variable_errors_instead_of_overflowing() {
        let env = Env::for_command();
        env.vars
            .write()
            .insert("x".to_string(), Val::String("x".to_string()));
        let error = eval_arithmetic_expr("x", &env).unwrap_err();
        assert!(
            error.contains("recursion"),
            "expected a recursion error, got {error:?}"
        );

        // Mutual recursion is caught the same way.
        env.vars
            .write()
            .insert("a".to_string(), Val::String("b".to_string()));
        env.vars
            .write()
            .insert("b".to_string(), Val::String("a".to_string()));
        assert!(eval_arithmetic_expr("a", &env).is_err());

        // The depth counter must unwind, so later evaluation still works.
        assert_eq!(eval_arithmetic_expr("1 + 1", &env).unwrap(), 2);
    }
}
