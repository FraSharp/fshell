// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use super::Closer;
use super::{dedent, parse_ansi_escapes, parse_string_parts, strip_leading_tabs, trim_block_tail};
use crate::ast::*;
use crate::{ParseError, Parser};

/// The error for a POSIX `if`, which native does not implement.
const POSIX_IF: &str = "POSIX `if ...; then` is not native syntax; use `if cond { ... }` or wrap the shell block in `sh { ... }`";

impl Parser {
    pub(crate) fn parse_match_pattern(&mut self) -> Result<MatchPattern, ParseError> {
        self.skip_whitespace();
        match self.peek() {
            Some('_') => {
                self.next_char();
                Ok(MatchPattern::Wildcard)
            }
            Some('{') => {
                self.next_char();
                let mut fields = Vec::new();
                let mut rest = false;
                self.skip_whitespace();
                while self.peek() != Some('}') && !self.is_eof() {
                    if self.peek() == Some('.') {
                        self.expect_str("..")?;
                        rest = true;
                        self.skip_whitespace();
                        break;
                    }
                    let field_name = self.parse_identifier()?;
                    self.skip_whitespace();
                    self.expect(':')?;
                    let pattern = self.parse_match_pattern()?;
                    fields.push((field_name, pattern));
                    self.skip_whitespace();
                    if self.peek() == Some(',') {
                        self.next_char();
                    }
                    self.skip_whitespace();
                }
                self.expect('}')?;
                Ok(MatchPattern::Map { fields, rest })
            }
            Some('"') => {
                // String literal pattern
                let expr = self.parse_string_literal()?;
                if let Expr::String(parts) = expr {
                    let has_interp = parts.iter().any(|p| matches!(p, StringPart::Expr { .. }));
                    if has_interp {
                        return Err(ParseError::SyntaxError {
                            message: "String interpolation is not supported in match patterns"
                                .to_string(),
                            span: self.error_span(),
                        });
                    }
                    let s = parts
                        .iter()
                        .filter_map(|p| match p {
                            StringPart::Lit { text, .. } => Some(text.as_str()),
                            StringPart::Expr { .. } => None,
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    Ok(MatchPattern::Literal(LiteralPattern::String(s)))
                } else {
                    Err(ParseError::SyntaxError {
                        message: "Expected string literal pattern".to_string(),
                        span: self.error_span(),
                    })
                }
            }
            Some(c) if c.is_ascii_digit() || c == '-' => {
                // Numeric literal pattern
                let expr = self.parse_number_literal()?;
                match expr {
                    Expr::Int(i) => Ok(MatchPattern::Literal(LiteralPattern::Int(i))),
                    Expr::Float(f) => Ok(MatchPattern::Literal(LiteralPattern::Float(f))),
                    _ => Err(ParseError::SyntaxError {
                        message: "Expected numeric literal pattern".to_string(),
                        span: self.error_span(),
                    }),
                }
            }
            _ => {
                // `null`/`true`/`false` are literals; any other bare identifier is
                // a binding that captures the matched value (`data: d` binds `d`).
                // String literals must be quoted.
                let ident = self.parse_identifier()?;
                match ident.as_str() {
                    "null" => Ok(MatchPattern::Literal(LiteralPattern::Null)),
                    "true" => Ok(MatchPattern::Literal(LiteralPattern::Bool(true))),
                    "false" => Ok(MatchPattern::Literal(LiteralPattern::Bool(false))),
                    _ => Ok(MatchPattern::Bind(ident)),
                }
            }
        }
    }

    pub(crate) fn parse_type_constraint(&mut self) -> Result<TypeConstraint, ParseError> {
        self.skip_whitespace();
        if self.peek() == Some('{') {
            self.next_char();
            let mut fields = Vec::new();
            let mut rest = false;
            self.skip_whitespace();
            while self.peek() != Some('}') {
                if self.peek() == Some('.') {
                    self.expect_str("..")?;
                    rest = true;
                    self.skip_whitespace();
                    if let Some(c) = self.peek()
                        && (c.is_ascii_alphabetic() || c == '_')
                    {
                        let _ = self.parse_identifier()?;
                    }
                    self.skip_whitespace();
                    break;
                }
                let name = self.parse_identifier()?;
                self.expect(':')?;
                let sub_constraint = self.parse_type_constraint()?;
                fields.push((name, sub_constraint));
                self.skip_whitespace();
                if self.peek() == Some(',') {
                    self.next_char();
                    self.skip_whitespace();
                } else {
                    break;
                }
            }
            self.expect('}')?;
            self.skip_whitespace();
            let mut alias = None;
            if self.match_keyword("as") {
                alias = Some(self.parse_identifier()?);
            }
            Ok(TypeConstraint::Structural {
                fields,
                rest,
                alias,
            })
        } else {
            let name = self.parse_identifier()?;
            Ok(TypeConstraint::Primitive(name))
        }
    }

    /// Parses a single expression.
    pub fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        let span = self.error_span();
        let _guard = super::RecursionGuard::new(&self.recursion_depth, span)?;
        crate::stack::guarded(|| {
            let start = self.pos;
            let expr = self.parse_expr_with_pipeline(true)?;
            let span = self.ast_span_from(start);
            Ok(Expr::Spanned {
                expr: Box::new(expr),
                span,
            })
        })
    }

    /// Parse a value expression (e.g. a right-hand side or condition), where
    /// `&&`/`||` are boolean operators rather than statement-level exit-status
    /// chaining.
    pub(crate) fn parse_expr_bool(&mut self) -> Result<Expr, ParseError> {
        let saved = self.bool_ops;
        self.bool_ops = true;
        let result = self.parse_expr();
        self.bool_ops = saved;
        result
    }

    /// Same as `parse_expr_bool`, but with explicit pipeline control.
    pub(crate) fn parse_expr_with_pipeline_bool(
        &mut self,
        allow_pipeline: bool,
    ) -> Result<Expr, ParseError> {
        let saved = self.bool_ops;
        self.bool_ops = true;
        let result = self.parse_expr_with_pipeline(allow_pipeline);
        self.bool_ops = saved;
        result
    }

    pub(crate) fn binary_operator(&mut self) -> Option<BinOp> {
        let c = self.peek()?;
        match c {
            '&' => {
                // `&&` is a boolean operator only in value/condition contexts;
                // at statement level it chains on exit status instead.
                if !self.bool_ops
                    || !(self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '&')
                {
                    return None;
                }
                self.pos += 2;
                Some(BinOp::And)
            }
            '|' => {
                if !self.bool_ops
                    || !(self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '|')
                {
                    return None;
                }
                self.pos += 2;
                Some(BinOp::Or)
            }
            '+' => {
                self.next_char();
                Some(BinOp::Add)
            }
            '-' => {
                if self.pos + 1 < self.input.len()
                    && (self.input[self.pos + 1] == '-'
                        || self.input[self.pos + 1].is_ascii_alphabetic()
                        || (self.cmd_arg_mode && self.input[self.pos + 1].is_ascii_digit()))
                {
                    // `--flag` or `-f` is a command-line flag, not the subtraction operator.
                    // Without this check, `cargo bench -p arg` is parsed as `bench - p`.
                    // In cmd_arg_mode, `-5` is a negative number argument (e.g. `git log --oneline -5`),
                    // not subtraction from the previous argument.
                    return None;
                }
                self.next_char();
                Some(BinOp::Sub)
            }
            '*' => {
                self.next_char();
                Some(BinOp::Mul)
            }
            '/' => {
                if self.cmd_arg_mode {
                    return None;
                }
                self.next_char();
                Some(BinOp::Div)
            }
            '=' if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '=' => {
                self.pos += 2;
                Some(BinOp::Eq)
            }
            '!' if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '=' => {
                self.pos += 2;
                Some(BinOp::Neq)
            }
            '<' => {
                if (self.redirect_mode || self.cmd_arg_mode)
                    && !(self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '=')
                {
                    return None;
                }
                self.next_char();
                let op = if self.peek() == Some('=') {
                    self.next_char();
                    BinOp::Lte
                } else {
                    BinOp::Lt
                };
                Some(op)
            }
            '>' => {
                if (self.redirect_mode || self.cmd_arg_mode)
                    && !(self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '=')
                {
                    // In redirect mode or command arg mode, `>` is not an infix operator
                    // (unless it's `>=`). Return None so the caller
                    // treats `>` as a pipeline-level redirect or arg boundary.
                    return None;
                }
                self.next_char();
                let op = if self.peek() == Some('=') {
                    self.next_char();
                    BinOp::Gte
                } else {
                    BinOp::Gt
                };
                Some(op)
            }
            '~' => {
                // In command-arg mode `~` is part of a literal bare word
                // (e.g. `file~`, `echo a ~ b`), not the regex-match operator.
                if self.cmd_arg_mode {
                    return None;
                }
                self.next_char();
                Some(BinOp::ReMatch)
            }
            _ => None,
        }
    }

    pub(crate) fn is_bracket_command(&self) -> bool {
        if self.peek() != Some('[') {
            return false;
        }
        let mut idx = self.pos + 1;
        while idx < self.input.len() && self.input[idx].is_whitespace() {
            idx += 1;
        }
        if idx >= self.input.len() {
            return false;
        }
        let mut first = String::new();
        if self.input[idx] == '"' || self.input[idx] == '\'' {
            let quote = self.input[idx];
            idx += 1;
            while idx < self.input.len() && self.input[idx] != quote {
                if self.input[idx] == '\\' {
                    idx += 1;
                }
                if idx < self.input.len() {
                    first.push(self.input[idx]);
                    idx += 1;
                }
            }
            if idx < self.input.len() {
                idx += 1;
            }
        } else {
            while idx < self.input.len()
                && !self.input[idx].is_whitespace()
                && self.input[idx] != ']'
                && self.input[idx] != ','
            {
                first.push(self.input[idx]);
                idx += 1;
            }
        }

        if first == "!" {
            return true;
        }
        if let Some(rest) = first.strip_prefix('-') {
            if rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                return true;
            }
        }

        while idx < self.input.len() && self.input[idx].is_whitespace() {
            idx += 1;
        }
        if idx >= self.input.len() {
            return false;
        }

        let mut second = String::new();
        if self.input[idx] == '"' || self.input[idx] == '\'' {
            let quote = self.input[idx];
            idx += 1;
            while idx < self.input.len() && self.input[idx] != quote {
                if self.input[idx] == '\\' {
                    idx += 1;
                }
                if idx < self.input.len() {
                    second.push(self.input[idx]);
                    idx += 1;
                }
            }
        } else {
            while idx < self.input.len()
                && !self.input[idx].is_whitespace()
                && self.input[idx] != ']'
                && self.input[idx] != ','
            {
                second.push(self.input[idx]);
                idx += 1;
            }
        }

        matches!(
            second.as_str(),
            "=" | "!=" | "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge"
        )
    }

    pub(crate) fn parse_expr_with_pipeline(
        &mut self,
        allow_pipeline: bool,
    ) -> Result<Expr, ParseError> {
        let span = self.error_span();
        let _guard = super::RecursionGuard::new(&self.recursion_depth, span)?;
        crate::stack::guarded(|| self.parse_expr_with_pipeline_inner(allow_pipeline))
    }

    /// Whether a token at `from` is followed by an operand on the same command
    /// line. A trailing operator is a command argument: `echo *` globs.
    fn infix_operand_follows(&self, from: usize) -> bool {
        let mut at = from;
        while at < self.input.len() && matches!(self.input[at], ' ' | '\t') {
            at += 1;
        }
        at < self.input.len()
            && !matches!(self.input[at], '\n' | '\r' | ';' | '|' | '&' | ')' | '}')
    }

    fn parse_expr_with_pipeline_inner(&mut self, allow_pipeline: bool) -> Result<Expr, ParseError> {
        // An expression that turns out to be a pipeline is parsed a second
        // time. The first parse may have queued here-document headers or read
        // bodies from a command substitution; the reparse must start from the
        // same parser state, not merely the same cursor.
        let checkpoint = self.checkpoint();

        self.skip_whitespace();
        if self.is_bracket_command() {
            let pipeline = self.parse_pipeline()?;
            return Ok(Expr::Pipeline(pipeline));
        }

        if allow_pipeline {
            self.skip_whitespace();
            // Check if it starts with a bare identifier (representing a command call pipeline stage)
            if let Some(ident) = self.peek_identifier()
                // `-x` begins a negation, never a command.
                && !ident.starts_with('-')
                && ident != "null"
                && ident != "true"
                && ident != "false"
                && ident != "and"
                && ident != "or"
                && ident != "if"
                && ident != "else"
                && ident != "while"
                && ident != "source"
                && ident != "match"
                && ident != "try"
                && ident != "catch"
                && ident != "with"
                && ident != "caps"
                && !(ident == "unsafe" && self.peek_block_keyword("unsafe"))
                && ident != "let"
                && ident != "fn"
                && ident != "exit"
                && ident != "on"
            {
                // Find the next character after the identifier
                let mut next_pos = self.pos;
                while next_pos < self.input.len() && self.input[next_pos].is_whitespace() {
                    next_pos += 1;
                }
                next_pos += ident.chars().count();
                let ident_end = next_pos;
                while next_pos < self.input.len() && self.input[next_pos].is_whitespace() {
                    next_pos += 1;
                }
                let next_char = if next_pos < self.input.len() {
                    Some(self.input[next_pos])
                } else {
                    None
                };

                let is_member_access = if next_char == Some('.') {
                    let char_after_dot = if next_pos + 1 < self.input.len() {
                        Some(self.input[next_pos + 1])
                    } else {
                        None
                    };
                    // Member access requires no whitespace between ident and dot
                    // (e.g. `hx.config` not `hx .config`, which is a command with a path arg)
                    next_pos == ident_end
                        && matches!(char_after_dot, Some(c) if c.is_ascii_alphabetic() || c == '_')
                } else {
                    false
                };

                // `r"..."` is a raw string literal, not a command named `r`
                // followed by an argument. Requires adjacency (`r "x"` is still a
                // command with an argument).
                let is_raw_string = ident == "r" && next_char == Some('"') && next_pos == ident_end;

                // Decide whether the leading word is a command name or the first
                // operand of a value expression, by looking at the token that
                // follows it. If the token is an infix operator the word is an
                // operand (expression); otherwise it is a command name and the rest
                // of the line is command words, redirections and pipes.
                //
                // `a + 1` / `sum + x` are expressions here, while `echo 1 + 2` is a
                // command because `1` follows `echo`. A `-` is deliberately *not* an
                // operator: after a command word it is a flag or the stdin/stdout
                // marker (`cmd - <<EOF`), not subtraction.
                // An operator needs a right operand on this command line: a word
                // followed by a trailing `*`, `+`, `=` or `and` is a command with an
                // argument (`echo *` globs), not an incomplete multiplication.
                let is_operator = match next_char {
                    // In a value/condition context `&&`/`||` are boolean
                    // operators, so `a && b` is an expression, not a command.
                    Some('&') => {
                        self.bool_ops
                            && next_pos + 1 < self.input.len()
                            && self.input[next_pos + 1] == '&'
                    }
                    Some('|') => {
                        self.bool_ops
                            && next_pos + 1 < self.input.len()
                            && self.input[next_pos + 1] == '|'
                    }
                    Some('+') => {
                        // A `+` that starts a word is an argument — `chmod +x`,
                        // `date +%Y`, `tail +3`, `set +e` — so after the leading
                        // word, `+` is addition only when spaced like an infix
                        // operator (`sum + x`), the same rule as `*`.
                        next_pos + 1 < self.input.len()
                            && self.input[next_pos + 1].is_whitespace()
                            && self.infix_operand_follows(next_pos + 1)
                    }
                    Some('=') | Some('!') => self.infix_operand_follows(next_pos + 1),
                    Some('*') => {
                        // * is multiplication only if followed by whitespace (binary op with spaces).
                        // Immediately followed by non-whitespace means it's a glob pattern (e.g., *.md, **/*.rs).
                        next_pos + 1 < self.input.len()
                            && self.input[next_pos + 1].is_whitespace()
                            && self.infix_operand_follows(next_pos + 1)
                    }
                    // In a value context a spaced `<`/`>` (or `<=`/`>=`)
                    // compares, `count > 3`; `>>`, `<<` and `<(` stay shell
                    // syntax. In a command they redirect.
                    Some('<' | '>') if self.bool_ops => {
                        let after =
                            next_pos + 1 + usize::from(self.input.get(next_pos + 1) == Some(&'='));
                        after < self.input.len()
                            && (after > next_pos + 1 || self.input[after].is_whitespace())
                            && self.infix_operand_follows(after)
                    }
                    Some('<') => {
                        // `<=` is comparison operator. `<` (and `<<`, `<<<`, `<(`) is redirection / command argument.
                        next_pos + 1 < self.input.len()
                            && self.input[next_pos + 1] == '='
                            && self.infix_operand_follows(next_pos + 2)
                    }
                    // A `-` after the leading word is a command argument, never
                    // subtraction: it is a flag (`-x`, `--long`, `-5`, `-$VAR`) or the
                    // POSIX stdin/stdout marker (`cmd -`, `python3 - <<'PY'`, `cat -
                    // file`). Subtraction in a command-capable position requires a
                    // value on the left (`$a - $b`, `1 - 2`, `$((...))`) or a value
                    // context (condition, interpolation, parenthesized expression).
                    Some('-') => false,
                    // A `/` that starts a word is a path argument — `ls /`,
                    // `cd /tmp`, `ls /$dir` — so it divides only when spaced
                    // like an infix operator, the same rule as `*` and `+`.
                    Some('/') => {
                        next_pos + 1 < self.input.len()
                            && self.input[next_pos + 1].is_whitespace()
                            && self.infix_operand_follows(next_pos + 1)
                    }
                    _ => {
                        let mut temp_pos = next_pos;
                        let mut next_ident = String::new();
                        while temp_pos < self.input.len() {
                            let c = self.input[temp_pos];
                            if c.is_alphanumeric() || c == '_' {
                                next_ident.push(c);
                                temp_pos += 1;
                            } else {
                                break;
                            }
                        }
                        (next_ident == "and" || next_ident == "or")
                            && self.infix_operand_follows(temp_pos)
                    }
                };

                if !is_member_access && !is_operator && !is_raw_string {
                    let pipeline = self.parse_pipeline()?;
                    return Ok(Expr::Pipeline(pipeline));
                }
            }

            // A boundary operator can open a pipeline that reads its input:
            // `@json < data.json`, or standard input itself.
            if self.peek() == Some('@')
                && self
                    .input
                    .get(self.pos + 1)
                    .is_some_and(|c| c.is_ascii_alphabetic())
            {
                let pipeline = self.parse_pipeline()?;
                return Ok(Expr::Pipeline(pipeline));
            }

            // Check for path-like command names (/bin/ls, ./foo, ~/bin/tool)
            if matches!(self.peek(), Some('/') | Some('~')) {
                let pipeline = self.parse_pipeline()?;
                return Ok(Expr::Pipeline(pipeline));
            }
            if self.peek() == Some('.') && self.pos + 1 < self.input.len() {
                let next = self.input[self.pos + 1];
                if next == '/' || next == '.' {
                    let pipeline = self.parse_pipeline()?;
                    return Ok(Expr::Pipeline(pipeline));
                }
            }

            // Check for input redirection at statement/pipeline start (< in.txt or 0< in.txt)
            if self.peek() == Some('<')
                && !(self.pos + 1 < self.input.len()
                    && (self.input[self.pos + 1] == '<' || self.input[self.pos + 1] == '('))
            {
                let pipeline = self.parse_pipeline()?;
                return Ok(Expr::Pipeline(pipeline));
            }
            if self.peek() == Some('0')
                && self.pos + 1 < self.input.len()
                && self.input[self.pos + 1] == '<'
                && !(self.pos + 2 < self.input.len()
                    && (self.input[self.pos + 2] == '<' || self.input[self.pos + 2] == '('))
            {
                let pipeline = self.parse_pipeline()?;
                return Ok(Expr::Pipeline(pipeline));
            }
        }

        // Where a command may stand, `<` and `>` after a value redirect it; in
        // a value context they compare.
        let saved_redirect = self.redirect_mode;
        self.redirect_mode = saved_redirect || (allow_pipeline && !self.bool_ops);
        let lhs = self.parse_expr_with_precedence(0)?;
        self.redirect_mode = saved_redirect;

        // Check if it is a pipeline (after the main expression)
        let before_pipeline_whitespace = self.pos;
        self.skip_whitespace();
        let is_redirect = self.peek() == Some('>')
            || (self.peek() == Some('2')
                && self.pos + 1 < self.input.len()
                && self.input[self.pos + 1] == '>')
            || (self.peek() == Some('&')
                && self.pos + 1 < self.input.len()
                && self.input[self.pos + 1] == '>');
        let is_pipe = self.peek() == Some('|')
            && !(self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '|');
        if (is_pipe || is_redirect) && allow_pipeline {
            self.restore(checkpoint);
            let pipeline = self.parse_pipeline()?;
            return Ok(Expr::Pipeline(pipeline));
        } else {
            self.rewind(before_pipeline_whitespace);
        }

        // Check for member access (e.g. `$val.member`)
        let mut lhs = lhs;
        while self.peek() == Some('.') {
            self.next_char();
            let member = self.parse_identifier()?;
            lhs = Expr::MemberAccess {
                expr: Box::new(lhs),
                member,
            };
        }

        Ok(lhs)
    }

    /// Pratt parser entry for binary expressions with precedence.
    pub(crate) fn parse_expr_with_precedence(&mut self, min_prec: u8) -> Result<Expr, ParseError> {
        self.parse_operation(min_prec).map(|(expr, _)| expr)
    }

    /// The expression binding at `min_prec`, and whether the operators parsed
    /// for it end in a comparison. A comparison inside a grouped operand does
    /// not count: `(a < b) == c` chains nothing.
    fn parse_operation(&mut self, min_prec: u8) -> Result<(Expr, bool), ParseError> {
        let span = self.error_span();
        let _guard = super::RecursionGuard::new(&self.recursion_depth, span)?;
        crate::stack::guarded(|| self.parse_operation_inner(min_prec))
    }

    fn parse_operation_inner(&mut self, min_prec: u8) -> Result<(Expr, bool), ParseError> {
        let start = self.pos;
        // A grouped operand is a value of its own: no redirection ends it.
        let redirection_may_follow = std::mem::replace(&mut self.redirection_may_follow, false);
        let primary = self.parse_primary_expr();
        self.redirection_may_follow = redirection_may_follow;
        let mut lhs = primary?;
        let mut compared = false;

        loop {
            let before_whitespace = self.pos;
            self.skip_whitespace();
            // Check for keyword operators `and` / `or`
            if let Some(ident) = self.peek_identifier()
                && (ident == "and" || ident == "or")
            {
                let op = if ident == "and" {
                    BinOp::And
                } else {
                    BinOp::Or
                };
                // `and` binds tighter than `or`, matching every comparable
                // language: `a or b and c` parses as `a or (b and c)`.
                let prec = if ident == "and" { 2 } else { 1 };
                if prec < min_prec {
                    self.rewind(before_whitespace);
                    break;
                }
                // Consume the identifier
                for _ in 0..ident.len() {
                    self.next_char();
                }
                let (rhs, rhs_compared) = self.parse_operation(prec + 1)?;
                lhs = Expr::BinaryOp {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                    span: self.ast_span_from(start),
                };
                compared = rhs_compared;
                continue;
            }

            let crossed_newline = self.input[before_whitespace..self.pos].contains(&'\n');
            let operator_start = self.pos;
            match self.binary_operator() {
                Some(op) => {
                    let prec = op.precedence();
                    // Across a line break only a spaced operator continues the
                    // expression: `\n+ 2` does, while `\n/bin/ls` and
                    // `\n*.txt` start the next statement.
                    let spaced = self.peek().is_none_or(char::is_whitespace);
                    if prec < min_prec || (crossed_newline && !spaced) {
                        self.rewind(before_whitespace);
                        break;
                    }
                    // Comparisons do not chain. Where a stage's redirection
                    // may follow, a bare `<` or `>` after one is that
                    // redirection (`filter a == 1 > out.json`).
                    if op.is_comparison() && compared {
                        if self.redirection_may_follow && matches!(op, BinOp::Lt | BinOp::Gt) {
                            self.rewind(before_whitespace);
                            break;
                        }
                        return Err(ParseError::SyntaxError {
                            message: "comparisons do not chain; group one with parentheses"
                                .to_string(),
                            span: self.error_span_from(operator_start),
                        });
                    }
                    let (rhs, rhs_compared) = self.parse_operation(prec + 1)?;
                    lhs = Expr::BinaryOp {
                        op,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                        span: self.ast_span_from(start),
                    };
                    compared = op.is_comparison() || rhs_compared;
                }
                None => {
                    self.rewind(before_whitespace);
                    break;
                }
            }
        }

        Ok((lhs, compared))
    }

    pub(crate) fn parse_bare_path_or_string(&mut self) -> Result<Expr, ParseError> {
        let mut path = String::new();
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.next_char();
                match self.next_char() {
                    Some('\n') => {}
                    Some('\r') => {
                        if self.peek() == Some('\n') {
                            self.next_char();
                        }
                    }
                    Some(escaped) if escaped.is_whitespace() => path.push(escaped),
                    Some(escaped) => {
                        path.push('\\');
                        path.push(escaped);
                    }
                    None => {
                        return Err(ParseError::UnexpectedEof {
                            span: self.error_span(),
                        });
                    }
                }
            } else if c.is_alphanumeric()
                || c == '_'
                || c == '-'
                || c == '/'
                || c == '.'
                || c == '~'
                || c == '*'
                || c == '?'
                || c == '['
                || c == ']'
                || c == '!'
                || c == '{'
                || c == '}'
                || c == ','
                || c == ':'
                || c == '%'
                || c == '+'
                || (c == '=' && self.pos + 1 < self.input.len() && self.input[self.pos + 1] != '=')
                || c == '@'
            {
                path.push(self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                    span: self.error_span(),
                })?);
            } else {
                break;
            }
        }
        if path.is_empty() {
            return Err(ParseError::SyntaxError {
                message: "Expected path or bare string".to_string(),
                span: self.error_span(),
            });
        }
        Ok(Expr::String(vec![StringPart::unquoted(path)]))
    }

    /// Parse an optional `: Type` annotation on a variable declaration.
    ///
    /// Accepts the same type syntax as function parameters: a primitive name
    /// (`Int`, `String`, ...) or a structural map layout (`{ port: Int, .. }`).
    pub(crate) fn parse_type_annotation(&mut self) -> Result<Option<TypeConstraint>, ParseError> {
        self.skip_horizontal_whitespace();
        if self.peek() != Some(':') {
            return Ok(None);
        }
        self.next_char();
        self.skip_whitespace();
        Ok(Some(self.parse_type_constraint()?))
    }

    /// Parse one `map` projection: a field path (`a.b.c`), an expansion
    /// (`$x` or `(expr)`), or a bare field name.
    ///
    /// Projections are deliberately narrower than full expressions: a bare
    /// word names a field of the incoming record rather than a command, which
    /// is what lets `map pid command cpu` read as a field list.
    /// A bare name. Read against a record, it keeps its location, so a name
    /// the record cannot hold can be reported where it was written.
    fn parse_bare_name(&mut self) -> Result<Expr, ParseError> {
        let start = self.pos;
        let name = Expr::Ident(self.parse_identifier()?);
        Ok(if self.record_context {
            Expr::Spanned {
                expr: Box::new(name),
                span: self.ast_span_from(start),
            }
        } else {
            name
        })
    }

    /// Parse `parse` with bare names read against a record.
    pub(crate) fn in_record_context<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let saved = self.record_context;
        self.record_context = true;
        let result = parse(self);
        self.record_context = saved;
        result
    }

    pub(crate) fn parse_projection(&mut self) -> Result<Expr, ParseError> {
        let saved_arg = self.cmd_arg_mode;
        self.cmd_arg_mode = false;
        let mut expr = if self.peek() == Some('(') {
            // A parenthesized projection is a value expression: its bare words
            // name record fields, and nested brackets keep that meaning.
            self.next_char();
            let saved_context = self.value_context;
            self.value_context = true;
            let inner = self.parse_expr_with_pipeline(false);
            self.value_context = saved_context;
            let inner = inner?;
            self.skip_whitespace();
            self.expect(')')?;
            inner
        } else if self.peek() == Some('$') {
            self.parse_primary_expr()?
        } else {
            self.parse_bare_name()?
        };
        while self.peek() == Some('.') {
            self.next_char();
            let member = self.parse_identifier()?;
            expr = Expr::MemberAccess {
                expr: Box::new(expr),
                member,
            };
        }
        self.cmd_arg_mode = saved_arg;
        Ok(expr)
    }

    /// Parse one unquoted command argument.
    ///
    /// Command words are not expressions.  In particular, `2026-09-20`,
    /// `1+2`, and `file.name` are ordinary arguments and must not be reduced
    /// to arithmetic or member-access expressions.  Explicit expansions and
    /// quoted strings still use the expression parser so command arguments can
    /// contain variables, substitutions, and interpolation.
    pub(crate) fn parse_command_arg(&mut self) -> Result<Expr, ParseError> {
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut literal_quote = QuoteKind::Unquoted;
        let mut brace_depth = 0usize;
        let mut had_quoted_segment = false;
        let mut saw_segment = false;

        // Text accumulates per quoting form, and a change of form starts a new
        // fragment. Collapsing them into one buffer would lose exactly the
        // information that decides whether a character is data or pattern
        // syntax: `foo'*'*.rs` is one word in which only the trailing `*.rs`
        // may glob.
        fn flush_literal(parts: &mut Vec<StringPart>, literal: &mut String, quote: &mut QuoteKind) {
            if !literal.is_empty() {
                parts.push(StringPart::Lit {
                    text: std::mem::take(literal),
                    quote: *quote,
                });
            }
            *quote = QuoteKind::Unquoted;
        }

        fn push_text(
            parts: &mut Vec<StringPart>,
            literal: &mut String,
            quote: &mut QuoteKind,
            kind: QuoteKind,
            text: &str,
        ) {
            if *quote != kind && !literal.is_empty() {
                flush_literal(parts, literal, quote);
            }
            *quote = kind;
            literal.push_str(text);
        }

        while let Some(c) = self.peek() {
            if c.is_whitespace()
                || matches!(c, '|' | ';' | '&' | ')')
                || (c == '}' && brace_depth == 0)
                || ((c == '<' || c == '>')
                    && !(self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '('))
                || (c == '#' && (self.pos == 0 || self.input[self.pos - 1].is_whitespace()))
            {
                break;
            }

            saw_segment = true;
            match c {
                '\\' => {
                    self.next_char();
                    match self.next_char() {
                        Some('\n') => {}
                        Some('\r') => {
                            if self.peek() == Some('\n') {
                                self.next_char();
                            }
                        }
                        Some(escaped) if escaped.is_whitespace() => push_text(
                            &mut parts,
                            &mut literal,
                            &mut literal_quote,
                            QuoteKind::Escaped,
                            &escaped.to_string(),
                        ),
                        // Shell syntax characters lose their quoting
                        // backslash before reaching argv. Keep the narrow
                        // unknown-escape preservation below for regexes such
                        // as `\\.rs$`, but do not pass `\\;` to utilities such
                        // as `find`, which require a literal `;` terminator.
                        Some(escaped)
                            if matches!(
                                escaped,
                                '|' | ';' | '&' | '<' | '>' | '(' | ')' | '{' | '}' | '[' | ']'
                            ) =>
                        {
                            push_text(
                                &mut parts,
                                &mut literal,
                                &mut literal_quote,
                                QuoteKind::Escaped,
                                &escaped.to_string(),
                            );
                        }
                        Some(escaped) => {
                            // Keep unknown escapes intact for regexes and other
                            // command arguments; escaped whitespace is the one
                            // case where the backslash is syntactic.
                            let mut retained = String::from('\\');
                            retained.push(escaped);
                            push_text(
                                &mut parts,
                                &mut literal,
                                &mut literal_quote,
                                QuoteKind::Escaped,
                                &retained,
                            );
                        }
                        None => {
                            return Err(ParseError::UnexpectedEof {
                                span: self.error_span(),
                            });
                        }
                    }
                }
                '"' => {
                    had_quoted_segment = true;
                    flush_literal(&mut parts, &mut literal, &mut literal_quote);
                    if self.pos + 2 < self.input.len()
                        && self.input[self.pos + 1] == '"'
                        && self.input[self.pos + 2] == '"'
                    {
                        let quoted = self.parse_triple_quoted_string()?;
                        match quoted {
                            Expr::MultiLineString {
                                parts: quoted_parts,
                            } => {
                                parts.extend(quoted_parts);
                            }
                            other => parts.push(StringPart::Expr {
                                expr: Box::new(other),
                                quote: QuoteKind::Double,
                            }),
                        }
                    } else {
                        let quoted = self.parse_string_literal()?;
                        match quoted {
                            Expr::String(quoted_parts) => parts.extend(quoted_parts),
                            other => parts.push(StringPart::Expr {
                                expr: Box::new(other),
                                quote: QuoteKind::Double,
                            }),
                        }
                    }
                }
                '\'' => {
                    // A quoted segment marks the argument as an explicit string, so
                    // the literal-coercion pass below must not retype it (single
                    // quotes are raw strings, exactly like double quotes).
                    had_quoted_segment = true;
                    if self.pos + 2 < self.input.len()
                        && self.input[self.pos + 1] == '\''
                        && self.input[self.pos + 2] == '\''
                    {
                        flush_literal(&mut parts, &mut literal, &mut literal_quote);
                        let quoted = self.parse_triple_single_quoted_string()?;
                        match quoted {
                            Expr::MultiLineString {
                                parts: quoted_parts,
                            } => {
                                parts.extend(quoted_parts);
                            }
                            other => parts.push(StringPart::Expr {
                                expr: Box::new(other),
                                quote: QuoteKind::Single,
                            }),
                        }
                        continue;
                    }
                    let open = self.pos;
                    self.next_char();
                    let mut quoted = String::new();
                    loop {
                        match self.next_char() {
                            Some('\'') => break,
                            Some(ch) => quoted.push(ch),
                            None => {
                                return Err(ParseError::Incomplete {
                                    construct: "squote",
                                    message: "unterminated string".to_string(),
                                    span: self.error_span(),
                                    closer: Closer::new("'".into(), self.mark(open, 1)),
                                });
                            }
                        }
                    }
                    push_text(
                        &mut parts,
                        &mut literal,
                        &mut literal_quote,
                        QuoteKind::Single,
                        &quoted,
                    );
                }
                '$' => {
                    let is_expansion = self.pos + 1 < self.input.len()
                        && (matches!(
                            self.input[self.pos + 1],
                            '{' | '(' | '\'' | '?' | '#' | '@' | '*' | '$' | '!'
                        ) || self.input[self.pos + 1].is_ascii_digit()
                            || self.input[self.pos + 1].is_ascii_alphabetic()
                            || self.input[self.pos + 1] == '_');
                    if !is_expansion {
                        self.next_char();
                        push_text(
                            &mut parts,
                            &mut literal,
                            &mut literal_quote,
                            QuoteKind::Unquoted,
                            "$",
                        );
                        continue;
                    }
                    flush_literal(&mut parts, &mut literal, &mut literal_quote);
                    let saved_arg = self.cmd_arg_mode;
                    self.cmd_arg_mode = false;
                    let expansion = self.parse_primary_expr()?;
                    self.cmd_arg_mode = saved_arg;
                    match expansion {
                        Expr::String(expanded_parts) => parts.extend(expanded_parts),
                        other => parts.push(StringPart::Expr {
                            expr: Box::new(other),
                            quote: QuoteKind::Unquoted,
                        }),
                    }
                }
                '`' => {
                    flush_literal(&mut parts, &mut literal, &mut literal_quote);
                    let substitution = self.parse_backquote_substitution()?;
                    parts.push(StringPart::Expr {
                        expr: Box::new(substitution),
                        quote: QuoteKind::Unquoted,
                    });
                }
                '<' | '>' if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '(' => {
                    flush_literal(&mut parts, &mut literal, &mut literal_quote);
                    let saved_arg = self.cmd_arg_mode;
                    self.cmd_arg_mode = false;
                    let expansion = self.parse_primary_expr()?;
                    self.cmd_arg_mode = saved_arg;
                    parts.push(StringPart::Expr {
                        expr: Box::new(expansion),
                        quote: QuoteKind::Unquoted,
                    });
                }
                '(' if parts.is_empty() && literal.is_empty() => {
                    let saved_arg = self.cmd_arg_mode;
                    self.cmd_arg_mode = false;
                    let expression = self.parse_primary_expr()?;
                    self.cmd_arg_mode = saved_arg;
                    parts.push(StringPart::Expr {
                        expr: Box::new(expression),
                        quote: QuoteKind::Unquoted,
                    });
                }
                // Raw string argument: `grep r"\.tmp$"`. Only at the start of a
                // word: in `bar"y"` the `r` is text before a quoted word.
                'r' if parts.is_empty()
                    && literal.is_empty()
                    && self.pos + 1 < self.input.len()
                    && self.input[self.pos + 1] == '"'
                    && !(self.pos + 2 < self.input.len() && self.input[self.pos + 2] == '"') =>
                {
                    had_quoted_segment = true;
                    self.next_char(); // consume 'r'
                    let raw = self.parse_raw_string_content()?;
                    // A raw string is literal text: never a pattern, never split.
                    push_text(
                        &mut parts,
                        &mut literal,
                        &mut literal_quote,
                        QuoteKind::Single,
                        &raw,
                    );
                }
                '{' if parts.is_empty() && literal.is_empty() && !self.is_brace_expansion() => {
                    // `{}` is the standard opaque placeholder used by
                    // `find -exec`. It is an external-command argument, not
                    // an empty structured map; preserve the token exactly so
                    // native external execution has POSIX-compatible argv.
                    if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '}' {
                        self.next_char();
                        self.next_char();
                        push_text(
                            &mut parts,
                            &mut literal,
                            &mut literal_quote,
                            QuoteKind::Unquoted,
                            "{}",
                        );
                        continue;
                    }
                    // Preserve fshell map literals as structured command arguments.
                    let saved_arg = self.cmd_arg_mode;
                    self.cmd_arg_mode = false;
                    let map = self.parse_primary_expr()?;
                    self.cmd_arg_mode = saved_arg;
                    return Ok(map);
                }
                _ => {
                    let ch = self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                        span: self.error_span(),
                    })?;
                    push_text(
                        &mut parts,
                        &mut literal,
                        &mut literal_quote,
                        QuoteKind::Unquoted,
                        &ch.to_string(),
                    );
                }
            }
            if c == '{' {
                brace_depth += 1;
            } else if c == '}' {
                brace_depth = brace_depth.saturating_sub(1);
            }
        }

        flush_literal(&mut parts, &mut literal, &mut literal_quote);
        if parts.is_empty() {
            if saw_segment {
                return Ok(Expr::String(Vec::new()));
            }
            return Err(ParseError::SyntaxError {
                message: "Expected command argument".to_string(),
                span: self.error_span(),
            });
        }
        if !had_quoted_segment && parts.len() == 1 {
            if let Some(only) = parts.pop() {
                match only {
                    StringPart::Expr { expr, .. } => return Ok(*expr),
                    StringPart::Lit { text: value, quote } => {
                        if value == "true" {
                            return Ok(Expr::Bool(true));
                        }
                        if value == "false" {
                            return Ok(Expr::Bool(false));
                        }
                        if value == "null" {
                            return Ok(Expr::Null);
                        }
                        // A word is typed as a number only when it is that
                        // number's canonical spelling, so the text a command
                        // receives is never rewritten: `+2`, `007`, `1_000`,
                        // `1e5` and `1.50` stay the words they were written as.
                        if let Ok(integer) = value.parse::<i64>()
                            && integer.to_string() == value
                        {
                            return Ok(Expr::Int(integer));
                        }
                        if value.contains('.')
                            && let Ok(float) = value.parse::<f64>()
                            && float.is_finite()
                            && float.to_string() == value
                        {
                            return Ok(Expr::Float(float));
                        }
                        parts.push(StringPart::Lit { text: value, quote });
                    }
                }
            }
        }
        Ok(Expr::String(parts))
    }

    pub(crate) fn parse_primary_expr(&mut self) -> Result<Expr, ParseError> {
        let span = self.error_span();
        let _guard = super::RecursionGuard::new(&self.recursion_depth, span)?;
        crate::stack::guarded(|| self.parse_primary_expr_inner())
    }

    fn parse_primary_expr_inner(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_atom()?;
        while self.peek() == Some('.') {
            if self.pos + 1 < self.input.len() {
                let next = self.input[self.pos + 1];
                if next == '/' || next == '.' {
                    break;
                }
            }
            self.next_char();
            let member = self.parse_identifier()?;
            lhs = Expr::MemberAccess {
                expr: Box::new(lhs),
                member,
            };
        }
        Ok(lhs)
    }

    pub(crate) fn parse_atom(&mut self) -> Result<Expr, ParseError> {
        let span = self.error_span();
        let _guard = super::RecursionGuard::new(&self.recursion_depth, span)?;
        crate::stack::guarded(|| self.parse_atom_inner())
    }

    fn parse_atom_inner(&mut self) -> Result<Expr, ParseError> {
        self.skip_whitespace();
        if self.cmd_arg_mode
            && let Some(c) = self.peek()
        {
            if c == '=' {
                if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '=' {
                    // Let == be parsed as comparison operator
                } else if self.pos + 1 < self.input.len()
                    && !self.input[self.pos + 1].is_whitespace()
                {
                    // `=word` (e.g. `=foo`) is a single literal argument.
                    return self.parse_bare_path_or_string();
                } else {
                    self.next_char();
                    return Ok(Expr::String(vec![StringPart::unquoted("=".to_string())]));
                }
            }
            if c == '!' {
                if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '=' {
                    self.next_char();
                    self.next_char();
                    return Ok(Expr::String(vec![StringPart::unquoted("!=".to_string())]));
                }
                if self.pos + 1 < self.input.len() && self.input[self.pos + 1].is_whitespace() {
                    self.next_char();
                    return Ok(Expr::String(vec![StringPart::unquoted("!".to_string())]));
                }
            }
            if c == ']' {
                self.next_char();
                return Ok(Expr::String(vec![StringPart::unquoted("]".to_string())]));
            }
            // A leading `+flag` (e.g. `chmod +x file`) is a literal argument, not unary plus.
            if c == '+'
                && self.pos + 1 < self.input.len()
                && (self.input[self.pos + 1].is_ascii_alphabetic()
                    || self.input[self.pos + 1].is_ascii_digit())
            {
                return self.parse_bare_path_or_string();
            }
            // In command-arg mode, treat pure glob characters as literal string starters
            if c == '*' || c == '?' || c == '%' {
                return self.parse_bare_path_or_string();
            }
            // A leading `@` in command-arg mode is a literal bare string — npm
            // scope specifiers (`@opencode-ai/cli@next`), scp-style user@host:path,
            // or a lone `@` — not a boundary serialization operator (those are only
            // recognized at the start of a pipeline stage, see stmt.rs).
            if c == '@' {
                return self.parse_bare_path_or_string();
            }
        }
        // Check for `if` expression before other parsing
        if self.match_keyword("if") {
            return self.parse_if_expr();
        }
        // Check for here-string <<< before heredoc <<
        if self.peek() == Some('<')
            && self.pos + 2 < self.input.len()
            && self.input[self.pos + 1] == '<'
            && self.input[self.pos + 2] == '<'
        {
            return self.parse_here_string();
        }
        // Check for heredoc << before anything else in primary position
        if self.peek() == Some('<')
            && self.pos + 1 < self.input.len()
            && self.input[self.pos + 1] == '<'
        {
            return self.parse_heredoc_expr();
        }
        // Check for process substitution <( and >(
        if (self.peek() == Some('<') || self.peek() == Some('>'))
            && self.pos + 1 < self.input.len()
            && self.input[self.pos + 1] == '('
        {
            return self.parse_process_substitution();
        }

        match self.peek() {
            // Unary boolean negation: `!expr`
            Some('!') => {
                self.next_char(); // consume '!'
                let inner = self.parse_primary_expr()?;
                Ok(Expr::Not(Box::new(inner)))
            }
            Some('n') if self.match_keyword("null") => Ok(Expr::Null),
            Some('t') if self.match_keyword("true") => Ok(Expr::Bool(true)),
            Some('f') if self.match_keyword("false") => Ok(Expr::Bool(false)),
            Some('?') => {
                self.next_char();
                Ok(Expr::Ident("?".to_string()))
            }
            Some('$') => {
                self.next_char();
                // Check for $| inline pipeline
                if self.peek() == Some('|') {
                    return self.parse_inline_pipeline();
                }
                // Check for $( command substitution
                if self.peek() == Some('(') {
                    if let Some(arithmetic) = self.try_parse_arithmetic_expansion()? {
                        return Ok(arithmetic);
                    }
                    return self.parse_cmd_substitution();
                }
                // Check for $' ANSI-C quoting
                if self.peek() == Some('\'') {
                    return self.parse_ansi_c_quote_expr();
                }
                // Check for ${...} braced variable (with optional modifier)
                if self.peek() == Some('{') {
                    return self.parse_braced_variable();
                }
                // Check for $? last exit code
                if self.peek() == Some('?') {
                    self.next_char();
                    return Ok(Expr::Variable("?".to_string()));
                }
                // Check for positional / special variables: $#, $@, $*, $$, $!, $0, $1..$9
                if let Some(c) = self.peek() {
                    if c == '#' || c == '@' || c == '*' || c == '$' || c == '!' {
                        self.next_char();
                        return Ok(Expr::Variable(c.to_string()));
                    }
                }
                let Some(name) = self.parse_variable_name() else {
                    return Err(ParseError::ExpectedToken {
                        expected: "a variable name".to_string(),
                        found: self
                            .peek()
                            .map(|c| format!("`{c}`"))
                            .unwrap_or_else(|| "the end of the input".to_string()),
                        span: self.error_span(),
                    });
                };
                // If $VAR is immediately followed by `/`, combine both into an
                // interpolated string so that `$HOME/.config/fshell/init.fsh`
                // becomes a single command argument instead of two.
                if self.peek() == Some('/') {
                    let rest = self.parse_bare_path_or_string()?;
                    if let Expr::String(parts) = rest {
                        let mut combined = Vec::new();
                        combined.push(StringPart::Expr {
                            expr: Box::new(Expr::Variable(name)),
                            quote: QuoteKind::Unquoted,
                        });
                        combined.extend(parts);
                        return Ok(Expr::String(combined));
                    }
                }
                Ok(Expr::Variable(name))
            }
            // Raw string literal `r"..."`: no escapes, no interpolation. This is
            // an expression-position literal only; in command-argument position
            // `r"..."` keeps ordinary shell adjacency semantics (`r` concatenated
            // with a quoted word).
            Some('r')
                if self.pos + 1 < self.input.len()
                    && self.input[self.pos + 1] == '"'
                    && !(self.pos + 2 < self.input.len() && self.input[self.pos + 2] == '"') =>
            {
                self.next_char(); // consume 'r'
                let s = self.parse_raw_string_content()?;
                Ok(Expr::String(vec![StringPart::Lit {
                    text: s,
                    quote: QuoteKind::Single,
                }]))
            }
            Some('"') => {
                // Check for triple-quote """
                if self.pos + 2 < self.input.len()
                    && self.input[self.pos + 1] == '"'
                    && self.input[self.pos + 2] == '"'
                {
                    return self.parse_triple_quoted_string();
                }
                self.parse_string_literal()
            }
            Some('\'') => {
                // Triple-single-quoted raw text block: '''...'''
                if self.pos + 2 < self.input.len()
                    && self.input[self.pos + 1] == '\''
                    && self.input[self.pos + 2] == '\''
                {
                    return self.parse_triple_single_quoted_string();
                }
                let open = self.pos;
                self.next_char();
                let mut s = String::new();
                let mut closed = false;
                while let Some(c) = self.peek() {
                    if c == '\'' {
                        self.next_char();
                        closed = true;
                        break;
                    }
                    s.push(self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                        span: self.error_span(),
                    })?);
                }
                if !closed {
                    return Err(ParseError::Incomplete {
                        construct: "squote",
                        message: "unterminated string".to_string(),
                        span: self.error_span(),
                        closer: Closer::new("'".into(), self.mark(open, 1)),
                    });
                }
                Ok(Expr::String(vec![StringPart::Lit {
                    text: s,
                    quote: QuoteKind::Single,
                }]))
            }
            Some('`') => self.parse_backquote_substitution(),
            Some('(') => {
                self.next_char();
                let saved_arg = self.cmd_arg_mode;
                self.cmd_arg_mode = false;
                let expr = if self.value_context {
                    self.parse_expr_with_pipeline(false)?
                } else {
                    self.parse_expr()?
                };
                self.cmd_arg_mode = saved_arg;
                self.expect(')')?;
                Ok(expr)
            }
            Some('[') => {
                self.next_char();
                let mut elements = Vec::new();
                self.skip_whitespace();
                if self.peek() != Some(']') {
                    let saved_arg = self.cmd_arg_mode;
                    self.cmd_arg_mode = false;
                    loop {
                        elements.push(if self.value_context {
                            self.parse_expr_with_pipeline(false)?
                        } else {
                            self.parse_expr()?
                        });
                        self.skip_whitespace();
                        if self.peek() == Some(',') {
                            self.next_char();
                        } else {
                            break;
                        }
                    }
                    self.cmd_arg_mode = saved_arg;
                }
                self.expect(']')?;
                Ok(Expr::List(elements))
            }
            Some('{') => {
                // Brace expansion {a,b,c} or {1..5} takes priority over map literal.
                if self.is_brace_expansion() {
                    return self.parse_bare_path_or_string();
                }
                self.next_char();
                let mut pairs = Vec::new();
                self.skip_whitespace();
                if self.peek() == Some('}') {
                    self.next_char();
                    return Ok(Expr::Map(Vec::new()));
                }
                let map_literal = match self.peek() {
                    Some('"') => true,
                    Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                        let mut lookahead = self.pos;
                        while lookahead < self.input.len()
                            && (self.input[lookahead].is_alphanumeric()
                                || self.input[lookahead] == '_')
                        {
                            lookahead += 1;
                        }
                        while lookahead < self.input.len() && self.input[lookahead].is_whitespace()
                        {
                            lookahead += 1;
                        }
                        self.input.get(lookahead) == Some(&':')
                    }
                    _ => false,
                };
                if !map_literal {
                    let saved_arg = self.cmd_arg_mode;
                    self.cmd_arg_mode = false;
                    let expression = self.parse_expr()?;
                    self.cmd_arg_mode = saved_arg;
                    self.skip_whitespace();
                    self.expect('}')?;
                    return Ok(expression);
                }
                if self.peek() != Some('}') {
                    loop {
                        self.skip_whitespace();
                        let key = if self.peek() == Some('"') {
                            self.next_char(); // consume '"'
                            let mut s_val = String::new();
                            while let Some(c) = self.peek() {
                                if c == '"' {
                                    self.next_char(); // consume '"'
                                    break;
                                } else if c == '\\' {
                                    self.next_char();
                                    s_val.push_str(&self.parse_escape_seq()?);
                                } else {
                                    s_val.push(self.next_char().ok_or_else(|| {
                                        ParseError::UnexpectedEof {
                                            span: self.error_span(),
                                        }
                                    })?);
                                }
                            }
                            s_val
                        } else {
                            self.parse_identifier()?
                        };
                        self.expect(':')?;
                        let saved_arg = self.cmd_arg_mode;
                        self.cmd_arg_mode = false;
                        let val = self.parse_expr()?;
                        self.cmd_arg_mode = saved_arg;
                        pairs.push((key, val));
                        self.skip_whitespace();
                        if self.peek() == Some(',') {
                            self.next_char();
                        } else {
                            break;
                        }
                    }
                }
                self.expect('}')?;
                Ok(Expr::Map(pairs))
            }
            Some('/') | Some('~') | Some('.') => self.parse_bare_path_or_string(),
            // In a value, `-` before a variable, a name or a parenthesis
            // negates it; as a command argument it starts a flag.
            Some('-')
                if !self.cmd_arg_mode
                    && self.input.get(self.pos + 1).is_some_and(|c| {
                        *c == '(' || *c == '$' || c.is_alphabetic() || *c == '_'
                    }) =>
            {
                self.next_char();
                let operand = self.parse_primary_expr()?;
                Ok(Expr::Neg(Box::new(operand)))
            }
            Some(c) if c.is_ascii_digit() || c == '-' => {
                if c == '-'
                    && (self.pos + 1 >= self.input.len()
                        || !self.input[self.pos + 1].is_ascii_digit())
                {
                    self.parse_bare_path_or_string()
                } else {
                    self.parse_number_literal()
                }
            }
            _ => {
                // A bare identifier followed adjacently by `.name` is member
                // access (`user.name`, `cfg.host`), not a path. Path-like dotted
                // tokens (`./x`, `../y`, `file.txt` as an argument) go through
                // `parse_command_arg`, which does not use this branch.
                let ident = self.peek_identifier();
                if let Some(name) = &ident {
                    let end = self.pos + name.chars().count();
                    if !self.cmd_arg_mode
                        && end + 1 < self.input.len()
                        && self.input[end] == '.'
                        && (self.input[end + 1].is_ascii_alphabetic() || self.input[end + 1] == '_')
                    {
                        return self.parse_bare_name();
                    }
                }
                // Check if it is an identifier followed by path/glob/KV chars
                let is_path_or_kv = if let Some(ident) = &ident {
                    let next_pos = self.pos + ident.chars().count();
                    next_pos < self.input.len()
                        && (self.input[next_pos] == '/'
                            || self.input[next_pos] == '.'
                            || self.input[next_pos] == '*'
                            || self.input[next_pos] == '?'
                            || self.input[next_pos] == '['
                            || self.input[next_pos] == ':'
                            || (self.cmd_arg_mode
                                && self.input[next_pos] == '+'
                                && next_pos + 1 < self.input.len()
                                && !self.input[next_pos + 1].is_whitespace())
                            || (self.cmd_arg_mode
                                && self.input[next_pos] == '@'
                                && next_pos + 1 < self.input.len()
                                && !self.input[next_pos + 1].is_whitespace())
                            || (self.cmd_arg_mode
                                && matches!(
                                    self.input[next_pos],
                                    '~' | '\\' | ']' | '{' | ',' | '%'
                                )
                                && (next_pos + 1 >= self.input.len()
                                    || !self.input[next_pos + 1].is_whitespace()))
                            || (self.input[next_pos] == '='
                                && (next_pos + 1 >= self.input.len()
                                    || self.input[next_pos + 1] != '=')))
                } else {
                    false
                };
                if is_path_or_kv {
                    self.parse_bare_path_or_string()
                } else if self.cmd_arg_mode && ident.is_none() {
                    // In command-arg mode any unrecognized leading character is a
                    // literal bare word (e.g. `,foo`, `:foo`, `\foo`), never an error.
                    self.parse_bare_path_or_string()
                } else if ident.is_some() {
                    self.parse_bare_name()
                } else if self.is_eof() {
                    Err(ParseError::UnexpectedEof {
                        span: self.error_span(),
                    })
                } else {
                    let c = self.peek().unwrap_or('\0');
                    let previous = self.input[..self.pos]
                        .iter()
                        .rev()
                        .find(|c| !c.is_whitespace())
                        .copied();
                    let span = self.error_span();
                    Err(match (previous, c) {
                        (Some('('), ')') => ParseError::EmptyParentheses { span },
                        (Some(',' | '[' | '{'), ',') => ParseError::ExtraComma { span },
                        _ => ParseError::ExpectedToken {
                            expected: "an expression".to_string(),
                            found: format!("`{c}`"),
                            span,
                        },
                    })
                }
            }
        }
    }

    fn try_parse_dollar_var(&mut self) -> Result<Option<Expr>, ParseError> {
        match self.peek() {
            Some('{') => {
                let saved_arg = self.cmd_arg_mode;
                self.cmd_arg_mode = false;
                let e = self.parse_braced_variable()?;
                self.cmd_arg_mode = saved_arg;
                Ok(Some(e))
            }
            Some(sp @ ('?' | '#' | '@' | '*' | '$' | '!')) => {
                self.next_char();
                Ok(Some(Expr::Variable(sp.to_string())))
            }
            _ => Ok(self.parse_variable_name().map(Expr::Variable)),
        }
    }

    /// Parse `$| pipeline |` — inline pipeline capture expression.
    /// Called after `$` has been consumed, with `|` as the current char.
    pub(crate) fn parse_inline_pipeline(&mut self) -> Result<Expr, ParseError> {
        self.next_char(); // consume the | after $
        self.skip_whitespace();

        let mut stages = Vec::new();

        loop {
            if self.is_eof() || self.peek() == Some('|') {
                return Err(ParseError::SyntaxError {
                    message: "empty pipeline in inline capture".to_string(),
                    span: self.error_span(),
                });
            }
            stages.push(self.parse_pipeline_stage()?);
            self.skip_whitespace();

            // Must see | now
            if self.peek() != Some('|') {
                return Err(ParseError::SyntaxError {
                    message: "expected | to close inline pipeline".to_string(),
                    span: self.error_span(),
                });
            }

            // Peek past | to determine if it's closing or a stage separator
            self.next_char(); // consume |
            self.skip_horizontal_whitespace();

            let is_closing = self.is_eof()
                || self
                    .peek()
                    .is_none_or(|c| matches!(c, '\n' | ';' | ')' | '}' | '#'));

            if is_closing {
                break;
            }
            // Otherwise | is a stage separator — continue to next stage
        }

        Ok(Expr::InlinePipeline(Pipeline::new(stages)))
    }

    /// Parse `$(( … ))` with the current char at its first `(`. Returns
    /// `None`, consuming nothing, when no matching `))` closes it — then it is a
    /// command substitution whose body starts with a subshell (`$((a) | b)`).
    ///
    /// The body is shell arithmetic, not a native expression: it is kept as
    /// interpolated text (`$x`, `${…}` and `$(…)` expand first, as in POSIX)
    /// and evaluated by the shared arithmetic evaluator, so `%`, `<<`, `?:`,
    /// `+=` and numeric strings mean exactly what they mean in any shell.
    pub(crate) fn try_parse_arithmetic_expansion(&mut self) -> Result<Option<Expr>, ParseError> {
        if !(self.peek() == Some('(') && self.input.get(self.pos + 1) == Some(&'(')) {
            return Ok(None);
        }
        let body_start = self.pos + 2;
        let mut depth = 0usize;
        let mut i = body_start;
        let mut quote: Option<char> = None;
        let body_end = loop {
            let Some(&c) = self.input.get(i) else {
                return Ok(None);
            };
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), '\\') => i += 1,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '\\') => i += 1,
                (None, '(') => depth += 1,
                (None, ')') if depth > 0 => depth -= 1,
                (None, ')') => {
                    if self.input.get(i + 1) == Some(&')') {
                        break i;
                    }
                    return Ok(None);
                }
                (None, _) => {}
            }
            i += 1;
        };
        let start = self.pos;
        let body: String = self.input[body_start..body_end].iter().collect();
        let parts =
            super::parse_string_parts_inner(&body).map_err(|e| ParseError::SyntaxError {
                message: format!("invalid arithmetic expansion: {e}"),
                span: self.error_span_from(start),
            })?;
        self.pos = body_end + 2;
        Ok(Some(Expr::ArithmeticExpansion(Box::new(Expr::String(
            parts,
        )))))
    }

    /// Parse `$(pipeline)` — command substitution, desugars to inline pipeline.
    /// Called after `$` has been consumed, with `(` as the current char.
    pub(crate) fn parse_cmd_substitution(&mut self) -> Result<Expr, ParseError> {
        self.next_char(); // consume (
        // Parse the body as a statement list terminated by `)`, so a redirection,
        // a command list, an and-or list, or an assignment inside `$(...)` is
        // accepted the way POSIX allows.
        let stmts = self.parse_statements_until(')')?;
        // Always a substitution, whose value is one value (see the evaluator).
        // The structured capture of a pipeline's records is `$| … |`.
        Ok(Expr::Substitution(stmts))
    }

    /// Parse `` `…` `` — the POSIX spelling of `$(…)`. Called with the opening
    /// backquote as the current char. Inside, a backslash quotes only `$`,
    /// `` ` `` and `\`; any other backslash is kept for the body.
    pub(crate) fn parse_backquote_substitution(&mut self) -> Result<Expr, ParseError> {
        let start = self.pos;
        self.next_char(); // consume `
        let mut body = String::new();
        loop {
            match self.next_char() {
                None => {
                    return Err(ParseError::Incomplete {
                        construct: "quoted string",
                        message: "unterminated command substitution".to_string(),
                        span: self.error_span(),
                        closer: Closer::new("`".into(), self.mark(start, 1)),
                    });
                }
                Some('`') => break,
                Some('\\') => match self.next_char() {
                    Some(c @ ('$' | '`' | '\\')) => body.push(c),
                    Some(c) => {
                        body.push('\\');
                        body.push(c);
                    }
                    None => {
                        return Err(ParseError::Incomplete {
                            construct: "quoted string",
                            message: "unterminated command substitution".to_string(),
                            span: self.error_span(),
                            closer: Closer::new("`".into(), self.mark(start, 1)),
                        });
                    }
                },
                Some(c) => body.push(c),
            }
        }
        let stmts = Parser::new(&body)
            .parse_statements()
            .map_err(|e| ParseError::SyntaxError {
                message: format!("invalid command in backquote substitution: {e}"),
                span: self.error_span_from(start),
            })?;
        Ok(Expr::Substitution(stmts))
    }

    /// Parse `<(pipeline)` or `>(pipeline)` process substitution.
    pub(crate) fn parse_process_substitution(&mut self) -> Result<Expr, ParseError> {
        let direction = if self.peek() == Some('<') {
            ProcessSubstDirection::Input
        } else {
            ProcessSubstDirection::Output
        };
        self.next_char(); // consume < or >
        self.next_char(); // consume (
        self.skip_whitespace();

        let mut stages = Vec::new();
        let mut boundaries = Vec::new();

        loop {
            if self.peek() == Some(')') {
                self.next_char(); // consume )
                break;
            }
            stages.push(self.parse_pipeline_stage()?);
            self.skip_whitespace();
            // Trailing redirections for this stage, e.g. `>(gzip > out.gz)`.
            while let Some(r) = self.parse_redirect()? {
                stages.push(r);
                self.skip_whitespace();
            }

            if self.peek() == Some(')') {
                self.next_char();
                break;
            }
            if self.peek() == Some('|') {
                self.next_char(); // consume | as stage separator
                boundaries.push(stages.len());
                self.skip_whitespace();
                if self.peek() == Some(')') {
                    self.next_char(); // consume )
                    break;
                }
                continue;
            }
            return Err(ParseError::SyntaxError {
                message: "expected ) to close process substitution".to_string(),
                span: self.error_span(),
            });
        }

        Ok(Expr::ProcessSubst {
            direction,
            pipeline: Pipeline { stages, boundaries },
        })
    }

    /// Parse `${var}`, `${var:modifier}`, `${var#pattern}`, `${var/pattern/replacement}`, etc.
    pub(crate) fn parse_braced_variable(&mut self) -> Result<Expr, ParseError> {
        self.next_char(); // consume {

        // Check for ${#var} — string length
        if self.peek() == Some('#') {
            self.next_char(); // consume #
            let name = self.parse_identifier()?;
            self.expect('}')?;
            return Ok(Expr::VarWithModifier {
                name,
                modifier: ParamModifier::StringLength,
            });
        }

        let name = self.parse_identifier()?;
        let mut modifier = None;

        if self.peek() == Some(':') {
            self.next_char(); // consume :
            match self.peek() {
                // `${var: -N}` — substring with a signed offset. The space
                // disambiguates it from the POSIX `${var:-word}` default form.
                Some(c) if c.is_whitespace() => {
                    self.skip_whitespace();
                    let offset = self.parse_signed_int()?;
                    let length = if self.peek() == Some(':') {
                        self.next_char();
                        Some(self.parse_unsigned_int()?)
                    } else {
                        None
                    };
                    modifier = Some(ParamModifier::Substring { offset, length });
                }
                // :t, :h, :r, :e — legacy path modifiers (single char)
                Some('t') => {
                    self.next_char();
                    modifier = Some(ParamModifier::Tail);
                }
                Some('h') => {
                    self.next_char();
                    modifier = Some(ParamModifier::Head);
                }
                Some('r') => {
                    self.next_char();
                    modifier = Some(ParamModifier::Root);
                }
                Some('e') => {
                    self.next_char();
                    modifier = Some(ParamModifier::Ext);
                }
                Some('u') => {
                    self.next_char();
                    modifier = Some(ParamModifier::Upper);
                }
                Some('l') => {
                    self.next_char();
                    modifier = Some(ParamModifier::Lower);
                }
                // `:-` is the POSIX default-value form (`${var:-word}`, so
                // `${var:-1}` defaults to "1"). Use `${var: -1}` for a negative
                // substring offset.
                Some('-') => {
                    self.next_char(); // consume -
                    let default_expr = self.parse_modifier_value()?;
                    modifier = Some(ParamModifier::Default(Box::new(default_expr)));
                }
                Some('=') => {
                    self.next_char(); // consume =
                    let default_expr = self.parse_modifier_value()?;
                    modifier = Some(ParamModifier::AssignDefault(Box::new(default_expr)));
                }
                Some('?') => {
                    self.next_char(); // consume ?
                    let msg_expr = self.parse_modifier_value()?;
                    modifier = Some(ParamModifier::ErrorIfUnset(Box::new(msg_expr)));
                }
                Some('+') => {
                    self.next_char(); // consume +
                    let alt_expr = self.parse_modifier_value()?;
                    modifier = Some(ParamModifier::Alternate(Box::new(alt_expr)));
                }
                // Digit — substring (positive offset)
                Some(c) if c.is_ascii_digit() => {
                    let offset = self.parse_signed_int()?;
                    let length = if self.peek() == Some(':') {
                        self.next_char(); // consume :
                        Some(self.parse_unsigned_int()?)
                    } else {
                        None
                    };
                    modifier = Some(ParamModifier::Substring { offset, length });
                }
                Some(c) => {
                    return Err(ParseError::SyntaxError {
                        message: format!(
                            "unknown parameter expansion modifier ':{}' (expected u, l, t, h, r, e, digits, -, =, ?, or +)",
                            c
                        ),
                        span: self.error_span(),
                    });
                }
                None => {
                    return Err(ParseError::UnexpectedEof {
                        span: self.error_span(),
                    });
                }
            }
        } else if self.peek() == Some('#') {
            // # or ## — prefix removal
            self.next_char(); // consume #
            let global = self.peek() == Some('#');
            if global {
                self.next_char();
            } // consume second #
            let pattern = self.parse_operator_word(&['}'])?;
            modifier = Some(if global {
                ParamModifier::LongestPrefix(Box::new(pattern))
            } else {
                ParamModifier::ShortestPrefix(Box::new(pattern))
            });
        } else if self.peek() == Some('%') {
            // % or %% — suffix removal
            self.next_char(); // consume %
            let global = self.peek() == Some('%');
            if global {
                self.next_char();
            } // consume second %
            let pattern = self.parse_operator_word(&['}'])?;
            modifier = Some(if global {
                ParamModifier::LongestSuffix(Box::new(pattern))
            } else {
                ParamModifier::ShortestSuffix(Box::new(pattern))
            });
        } else if self.peek() == Some('/') {
            // /pat/repl or //pat/repl — replace
            self.next_char(); // consume first /
            let global = self.peek() == Some('/');
            if global {
                self.next_char();
            } // consume second /
            let pattern = self.parse_operator_word(&['/', '}'])?;
            let replacement = if self.peek() == Some('/') {
                self.next_char();
                self.parse_operator_word(&['}'])?
            } else {
                Expr::String(vec![StringPart::unquoted(String::new())])
            };
            modifier = Some(ParamModifier::Replace {
                pattern: Box::new(pattern),
                replacement: Box::new(replacement),
                global,
            });
        }

        self.expect('}')?;

        match modifier {
            Some(m) => Ok(Expr::VarWithModifier { name, modifier: m }),
            None => Ok(Expr::Variable(name)),
        }
    }

    /// Parse a signed integer (optional minus followed by digits).
    fn parse_signed_int(&mut self) -> Result<i64, ParseError> {
        let negative = self.peek() == Some('-');
        if negative {
            self.next_char();
        }
        let mut num_str = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                num_str.push(c);
                self.next_char();
            } else {
                break;
            }
        }
        if num_str.is_empty() {
            return Err(ParseError::SyntaxError {
                message: "expected digits after '-'".to_string(),
                span: self.error_span(),
            });
        }
        let val: i64 = num_str.parse().map_err(|_| ParseError::SyntaxError {
            message: format!("number too large: {}", num_str),
            span: self.error_span(),
        })?;
        Ok(if negative { -val } else { val })
    }

    /// Parse an unsigned integer (digits only).
    fn parse_unsigned_int(&mut self) -> Result<u64, ParseError> {
        let mut num_str = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                num_str.push(c);
                self.next_char();
            } else {
                break;
            }
        }
        if num_str.is_empty() {
            return Err(ParseError::SyntaxError {
                message: "expected digits".to_string(),
                span: self.error_span(),
            });
        }
        num_str.parse().map_err(|_| ParseError::SyntaxError {
            message: format!("number too large: {}", num_str),
            span: self.error_span(),
        })
    }

    /// Parse the word of a `:-`, `:=`, `:?` or `:+` operator.
    fn parse_modifier_value(&mut self) -> Result<Expr, ParseError> {
        self.parse_operator_word(&['}'])
    }

    /// Parse a word inside `${...}`, ending before one of `ends`: literal
    /// text with `$`/`${...}` interpolation, quotes and backslash escapes.
    /// A bare word is literal text (bash semantics), never a command call.
    /// Quoted and escaped text keeps its quoting, so in a pattern it matches
    /// itself.
    fn parse_operator_word(&mut self, ends: &[char]) -> Result<Expr, ParseError> {
        let mut parts = Vec::new();
        let mut current_lit = String::new();
        let flush = |parts: &mut Vec<StringPart>, lit: &mut String| {
            if !lit.is_empty() {
                parts.push(StringPart::unquoted(std::mem::take(lit)));
            }
        };
        loop {
            match self.peek() {
                None => {
                    return Err(ParseError::UnexpectedEof {
                        span: self.error_span(),
                    });
                }
                Some(c) if ends.contains(&c) => break,
                Some('\\') => {
                    self.next_char();
                    let escaped = self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                        span: self.error_span(),
                    })?;
                    flush(&mut parts, &mut current_lit);
                    parts.push(StringPart::Lit {
                        text: escaped.to_string(),
                        quote: QuoteKind::Single,
                    });
                }
                Some('\'') => {
                    self.next_char();
                    flush(&mut parts, &mut current_lit);
                    let mut text = String::new();
                    loop {
                        match self.next_char() {
                            Some('\'') => break,
                            Some(c) => text.push(c),
                            None => {
                                return Err(ParseError::UnexpectedEof {
                                    span: self.error_span(),
                                });
                            }
                        }
                    }
                    parts.push(StringPart::Lit {
                        text,
                        quote: QuoteKind::Single,
                    });
                }
                Some('"') => {
                    // Quoted segment: delegate to the string literal parser and
                    // merge its parts (quote removal, escapes, interpolation).
                    flush(&mut parts, &mut current_lit);
                    if let Expr::String(inner) = self.parse_string_literal()? {
                        parts.extend(inner);
                    }
                }
                Some('$') => {
                    self.next_char();
                    flush(&mut parts, &mut current_lit);
                    if let Some(expr) = self.try_parse_dollar_var()? {
                        parts.push(StringPart::Expr {
                            expr: Box::new(expr),
                            quote: QuoteKind::Unquoted,
                        });
                    } else {
                        current_lit.push('$');
                    }
                }
                Some(c) => {
                    current_lit.push(c);
                    self.next_char();
                }
            }
        }
        flush(&mut parts, &mut current_lit);
        if parts.is_empty() {
            parts.push(StringPart::unquoted(String::new()));
        }
        Ok(Expr::String(parts))
    }

    /// Parse here-string: `<<< "string"` — syntactic sugar for `echo "string" |`.
    pub(crate) fn parse_here_string(&mut self) -> Result<Expr, ParseError> {
        self.next_char(); // consume first <
        self.next_char(); // consume second <
        self.next_char(); // consume third <
        self.skip_whitespace();
        let value = self.parse_primary_expr()?;
        // Build an echo command piped into the rest of the pipeline:
        // "echo value" as a single CommandCall stage
        let echo_stage = PipelineStage::CommandCall {
            name: "echo".to_string(),
            args: vec![value],
            env: Vec::new(),
            span: crate::span::Span::detached(),
        };
        Ok(Expr::Pipeline(Pipeline::new(vec![echo_stage])))
    }

    pub(crate) fn parse_if_expr(&mut self) -> Result<Expr, ParseError> {
        let span = self.error_span();
        let _guard = super::RecursionGuard::new(&self.recursion_depth, span)?;
        crate::stack::guarded(|| self.parse_if_expr_inner())
    }

    fn parse_if_expr_inner(&mut self) -> Result<Expr, ParseError> {
        self.skip_whitespace();
        // Parse condition
        let saved_arg = self.cmd_arg_mode;
        let saved_redirect = self.redirect_mode;
        self.cmd_arg_mode = false;
        self.redirect_mode = false;
        let condition_start = self.pos;
        let condition = match self.parse_expr_with_pipeline_bool(false) {
            Ok(condition) => condition,
            Err(err) => {
                return Err(self.posix_continuation(condition_start, "then", POSIX_IF, err));
            }
        };
        self.cmd_arg_mode = saved_arg;
        self.redirect_mode = saved_redirect;
        self.skip_whitespace();
        if self.at_posix_continuation("then") {
            let span = self.error_span();
            return Err(self.posix_syntax(POSIX_IF, span));
        }
        // Parse then body (required block)
        if let Err(err) = self.expect('{') {
            return Err(self.posix_continuation(condition_start, "then", POSIX_IF, err));
        }
        let then_body = self.parse_block_statements()?;
        // Parse optional else
        self.skip_whitespace();
        let else_body = if self.match_keyword("else") {
            self.skip_whitespace();
            // Check for `else if`
            if self.match_keyword("if") {
                let inner_if = self.parse_if_expr()?;
                Some(vec![Stmt::Expr(inner_if)])
            } else if self.peek() == Some('{') {
                self.expect('{')?;
                let body = self.parse_block_statements()?;
                Some(body)
            } else {
                return Err(ParseError::SyntaxError {
                    message: "expected block or if after else".to_string(),
                    span: self.error_span(),
                });
            }
        } else {
            None
        };
        Ok(Expr::If {
            condition: Box::new(condition),
            then_body,
            else_body,
        })
    }

    pub(crate) fn parse_string_literal(&mut self) -> Result<Expr, ParseError> {
        self.skip_whitespace();
        let open = self.pos;
        self.expect('"')?;
        let mut parts = Vec::new();
        let mut current_lit = String::new();

        loop {
            match self.peek() {
                None => {
                    return Err(ParseError::Incomplete {
                        construct: "dquote",
                        message: "unterminated string".to_string(),
                        span: self.error_span(),
                        closer: Closer::new("\"".into(), self.mark(open, 1)),
                    });
                }
                Some('"') => {
                    self.next_char();
                    break;
                }
                Some('\\') => {
                    self.next_char(); // skip '\\'
                    current_lit.push_str(&self.parse_escape_seq()?);
                }
                Some('`') => {
                    if !current_lit.is_empty() {
                        parts.push(StringPart::Lit {
                            text: std::mem::take(&mut current_lit),
                            quote: QuoteKind::Double,
                        });
                    }
                    let substitution = self.parse_backquote_substitution()?;
                    parts.push(StringPart::Expr {
                        expr: Box::new(substitution),
                        quote: QuoteKind::Double,
                    });
                }
                Some('$') => {
                    // Handle command substitution $(...) and arithmetic $((...)) inside double quotes.
                    // These must be interpolated (e.g. "a $(echo hi) b") rather than left literal.
                    if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '(' {
                        if !current_lit.is_empty() {
                            parts.push(StringPart::Lit {
                                text: std::mem::take(&mut current_lit),
                                quote: QuoteKind::Double,
                            });
                        }
                        self.next_char(); // consume '$'
                        if let Some(arithmetic) = self.try_parse_arithmetic_expansion()? {
                            parts.push(StringPart::Expr {
                                expr: Box::new(arithmetic),
                                quote: QuoteKind::Double,
                            });
                            continue;
                        }
                        // Command substitution $(...)
                        let expr = self.parse_cmd_substitution()?;
                        parts.push(StringPart::Expr {
                            expr: Box::new(expr),
                            quote: QuoteKind::Double,
                        });
                        continue;
                    }
                    self.next_char();
                    if !current_lit.is_empty() {
                        parts.push(StringPart::Lit {
                            text: std::mem::take(&mut current_lit),
                            quote: QuoteKind::Double,
                        });
                    }
                    if let Some(expr) = self.try_parse_dollar_var()? {
                        parts.push(StringPart::Expr {
                            expr: Box::new(expr),
                            quote: QuoteKind::Double,
                        });
                    } else {
                        current_lit.push('$');
                        continue;
                    }
                }
                Some('{') => {
                    // Check for {{ escape (literal brace)
                    if self.pos + 1 < self.input.len() && self.input[self.pos + 1] == '{' {
                        self.next_char(); // skip first {
                        self.next_char(); // skip second {
                        current_lit.push('{');
                    } else {
                        let brace = self.pos;
                        self.next_char();
                        if !current_lit.is_empty() {
                            parts.push(StringPart::Lit {
                                text: current_lit,
                                quote: QuoteKind::Double,
                            });
                            current_lit = String::new();
                        }
                        let saved_arg = self.cmd_arg_mode;
                        self.cmd_arg_mode = false;
                        // allow_pipeline=false so a bare identifier inside `{...}`
                        // is a variable reference (e.g. `"a{b}"`), not a command call.
                        let expr = self.parse_expr_with_pipeline(false);
                        self.cmd_arg_mode = saved_arg;
                        // Text that is not an expression and a `}` that never
                        // comes both mean the `{` was meant literally.
                        let brace_span = self.mark(brace, 1);
                        let unclosed = |error: ParseError| match error {
                            ParseError::Incomplete { .. } => error,
                            _ => ParseError::UnclosedInterpolation {
                                span: brace_span.clone().unwrap_or_else(|| error.span()),
                            },
                        };
                        let expr = expr.map_err(unclosed)?;
                        self.expect('}').map_err(unclosed)?;
                        parts.push(StringPart::Expr {
                            expr: Box::new(expr),
                            quote: QuoteKind::Double,
                        });
                    }
                }
                Some(_) => {
                    current_lit.push(self.next_char().ok_or_else(|| {
                        ParseError::UnexpectedEof {
                            span: self.error_span(),
                        }
                    })?);
                }
            }
        }
        if !current_lit.is_empty() {
            parts.push(StringPart::Lit {
                text: current_lit,
                quote: QuoteKind::Double,
            });
        }
        Ok(Expr::String(parts))
    }

    /// Parse a triple-quoted string """...""" with dedent and interpolation.
    pub(crate) fn parse_triple_quoted_string(&mut self) -> Result<Expr, ParseError> {
        let open = self.pos;
        // Consume the three opening quotes
        self.next_char(); // "
        self.next_char(); // "
        self.next_char(); // "

        // If the next char is a newline, consume it (opening newline is not content)
        if self.peek() == Some('\n') {
            self.next_char();
        }

        // Collect content until closing """
        let mut content = String::new();
        loop {
            match self.peek() {
                None => {
                    return Err(ParseError::Incomplete {
                        construct: "triple_dquote",
                        message: "unterminated string".to_string(),
                        span: self.error_span(),
                        closer: Closer::new("\"\"\"".into(), self.mark(open, 3)),
                    });
                }
                Some('"')
                    if self.pos + 2 < self.input.len()
                        && self.input[self.pos + 1] == '"'
                        && self.input[self.pos + 2] == '"' =>
                {
                    self.next_char(); // "
                    self.next_char(); // "
                    self.next_char(); // "
                    trim_block_tail(&mut content);
                    break;
                }
                Some(c) => {
                    content.push(c);
                    self.next_char();
                }
            }
        }

        let dedented = dedent(&content);
        let parts = parse_string_parts(&dedented, self.error_span())?;
        Ok(Expr::MultiLineString { parts })
    }

    /// Parse a raw string literal body. The current character is the opening
    /// `"`; content runs verbatim to the next `"` with no escapes or
    /// interpolation.
    fn parse_raw_string_content(&mut self) -> Result<String, ParseError> {
        if self.peek() != Some('"') {
            return Err(ParseError::ExpectedChar {
                expected: '"',
                found: self.peek().unwrap_or('\0'),
                span: self.error_span(),
            });
        }
        let open = self.pos;
        self.next_char(); // opening "
        let mut s = String::new();
        loop {
            match self.peek() {
                None => {
                    return Err(ParseError::Incomplete {
                        construct: "quoted string",
                        message: "unterminated string".to_string(),
                        span: self.error_span(),
                        closer: Closer::new("\"".into(), self.mark(open, 1)),
                    });
                }
                Some('"') => {
                    self.next_char();
                    break;
                }
                Some(c) => {
                    s.push(c);
                    self.next_char();
                }
            }
        }
        Ok(s)
    }

    /// Parse a triple-single-quoted raw text block: `'''...'''`. Content is
    /// taken verbatim (no interpolation, no escapes) and commonly indented lines
    /// are dedented, mirroring `"""..."""`.
    pub(crate) fn parse_triple_single_quoted_string(&mut self) -> Result<Expr, ParseError> {
        let open = self.pos;
        self.next_char(); // '
        self.next_char(); // '
        self.next_char(); // '
        if self.peek() == Some('\n') {
            self.next_char();
        }
        let mut content = String::new();
        loop {
            match self.peek() {
                None => {
                    return Err(ParseError::Incomplete {
                        construct: "triple_squote",
                        message: "unterminated string".to_string(),
                        span: self.error_span(),
                        closer: Closer::new("'''".into(), self.mark(open, 3)),
                    });
                }
                Some('\'')
                    if self.pos + 2 < self.input.len()
                        && self.input[self.pos + 1] == '\''
                        && self.input[self.pos + 2] == '\'' =>
                {
                    self.next_char();
                    self.next_char();
                    self.next_char();
                    trim_block_tail(&mut content);
                    break;
                }
                Some(c) => {
                    content.push(c);
                    self.next_char();
                }
            }
        }
        let dedented = dedent(&content);
        Ok(Expr::MultiLineString {
            parts: vec![StringPart::Lit {
                text: dedented,
                quote: QuoteKind::Single,
            }],
        })
    }

    /// Parse an ANSI-C quoted string: $'...' with C-style escape sequences.
    pub(crate) fn parse_ansi_c_quote_expr(&mut self) -> Result<Expr, ParseError> {
        // $' already consumed, we're at the opening '
        let open = self.pos;
        self.next_char(); // consume '
        let mut raw = String::new();
        loop {
            match self.peek() {
                Some('\'') => {
                    self.next_char(); // consume closing '
                    break;
                }
                Some('\\') => {
                    self.next_char();
                    if let Some(c) = self.next_char() {
                        raw.push('\\');
                        raw.push(c);
                    } else {
                        raw.push('\\');
                    }
                }
                Some(c) => {
                    raw.push(c);
                    self.next_char();
                }
                None => {
                    return Err(ParseError::Incomplete {
                        construct: "quoted string",
                        message: "unterminated string".to_string(),
                        span: self.error_span(),
                        closer: Closer::new("'".into(), self.mark(open.saturating_sub(1), 2)),
                    });
                }
            }
        }
        let interpreted = parse_ansi_escapes(&raw, self.error_span())?;
        Ok(Expr::AnsiCQuote(interpreted))
    }

    pub(crate) fn parse_heredoc_header(&mut self) -> Result<(String, bool, bool), ParseError> {
        // Assumes `<<` already consumed; parses optional `-` and the delimiter
        // word, skips trailing horizontal whitespace, but does NOT consume body.
        let strip_tabs = if self.peek() == Some('-') {
            self.next_char();
            true
        } else {
            false
        };
        self.skip_horizontal_whitespace();
        // The delimiter is one shell word after quote removal — `EOF`, `'EOF'`,
        // `"EOF"`, `E\OF` and `E"O"F` all name `EOF` and all suppress expansion
        // in the body. It is not expanded itself: `<<$X` names `$X`.
        let mut delimiter = String::new();
        let mut quoted = false;
        loop {
            match self.peek() {
                Some('\'') => {
                    quoted = true;
                    self.next_char();
                    loop {
                        match self.next_char() {
                            Some('\'') => break,
                            Some(c) => delimiter.push(c),
                            None => {
                                return Err(ParseError::Incomplete {
                                    construct: "heredoc",
                                    message: "unterminated here-document delimiter".to_string(),
                                    span: self.error_span(),
                                    closer: None,
                                });
                            }
                        }
                    }
                }
                Some('"') => {
                    quoted = true;
                    self.next_char();
                    loop {
                        match self.next_char() {
                            Some('"') => break,
                            Some('\\') if matches!(self.peek(), Some('"' | '\\' | '$' | '`')) => {
                                delimiter.push(self.next_char().expect("peeked a character"));
                            }
                            Some(c) => delimiter.push(c),
                            None => {
                                return Err(ParseError::Incomplete {
                                    construct: "heredoc",
                                    message: "unterminated here-document delimiter".to_string(),
                                    span: self.error_span(),
                                    closer: None,
                                });
                            }
                        }
                    }
                }
                Some('\\') => {
                    quoted = true;
                    self.next_char();
                    match self.next_char() {
                        Some(c) => delimiter.push(c),
                        None => {
                            return Err(ParseError::Incomplete {
                                construct: "heredoc",
                                message: "unterminated here-document delimiter".to_string(),
                                span: self.error_span(),
                                closer: None,
                            });
                        }
                    }
                }
                Some(c)
                    if !c.is_whitespace()
                        && !matches!(c, ';' | '&' | '|' | '<' | '>' | '(' | ')') =>
                {
                    delimiter.push(c);
                    self.next_char();
                }
                _ => break,
            }
        }
        if delimiter.is_empty() && !quoted {
            return Err(ParseError::SyntaxError {
                message: "here-document delimiter is missing".to_string(),
                span: self.error_span(),
            });
        }
        // Skip only horizontal whitespace after delimiter; the outer `parse_pipeline` will handle following `> file` redirects before body.
        while self.peek() == Some(' ') || self.peek() == Some('\t') {
            self.next_char();
        }
        Ok((delimiter, strip_tabs, quoted))
    }

    /// Read one here-document body starting at its first line and consume its
    /// terminator line. The caller has already consumed the newline that ends
    /// the command line carrying the header, so a blank first line is body
    /// content, not a separator.
    ///
    /// Returns the raw body (without the terminator). The parser is left after
    /// the terminator's line ending, which lets callers that only need to skip
    /// a body reuse the exact same terminator rules.
    pub(crate) fn read_heredoc_body_content(
        &mut self,
        delimiter: &str,
        strip_tabs: bool,
    ) -> Result<String, ParseError> {
        let mut content = String::new();
        let mut found_delimiter = false;
        loop {
            if self.is_eof() {
                break;
            }
            let saved = self.pos;
            let line = self.read_line_content();
            let trimmed_line = if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                &line
            };
            // The terminator must be the whole line: trailing blanks name a
            // different line, exactly as they do in posix.
            if trimmed_line == delimiter {
                self.rewind(saved);
                while let Some(c) = self.peek() {
                    if c == '\n' {
                        self.next_char();
                        break;
                    }
                    if c == '\r' {
                        self.next_char();
                        if self.peek() == Some('\n') {
                            self.next_char();
                        }
                        break;
                    }
                    self.next_char();
                }
                found_delimiter = true;
                break;
            }
            self.rewind(saved);
            while let Some(c) = self.peek() {
                if c == '\n' || c == '\r' {
                    if c == '\r' {
                        self.next_char();
                    }
                    break;
                }
                content.push(c);
                self.next_char();
            }
            content.push('\n');
            if self.peek() == Some('\n') {
                self.next_char();
            }
        }
        if !found_delimiter {
            return Err(ParseError::Incomplete {
                construct: "heredoc",
                message: format!("unterminated here-document: no line reads `{delimiter}`"),
                span: self.error_span(),
                closer: Closer::new(format!("\n{delimiter}"), None),
            });
        }
        Ok(content)
    }

    /// Read a here-document body and turn it into the expression that feeds its
    /// stage.
    pub(crate) fn collect_heredoc_body(
        &mut self,
        delimiter: &str,
        strip_tabs: bool,
        quoted: bool,
    ) -> Result<Expr, ParseError> {
        let content = self.read_heredoc_body_content(delimiter, strip_tabs)?;
        // The body is data: it keeps its indentation and its trailing
        // newline. Only `<<-` transforms it, and it does so whether the
        // delimiter is quoted or not; quoting decides expansion alone.
        let body = if strip_tabs {
            strip_leading_tabs(&content)
        } else {
            content
        };
        if quoted {
            Ok(Expr::RawMultiLineString(body))
        } else {
            let parts = parse_string_parts(&body, self.error_span())?;
            Ok(Expr::MultiLineString { parts })
        }
    }

    pub(crate) fn parse_heredoc_inner(&mut self) -> Result<(Expr, bool, bool), ParseError> {
        let (delimiter, strip_tabs, quoted) = self.parse_heredoc_header()?;
        // A value-position here-document binds the body that follows *this
        // line*. Nothing may follow the header on the same line: the body
        // starts at the next newline, so `let x = <<EOF ; echo hi` is a
        // syntax error rather than a header that swallows `; echo hi` into
        // the value. A trailing comment is harmless and allowed.
        self.skip_horizontal_whitespace();
        if self.peek() == Some('#') {
            while let Some(c) = self.peek() {
                if c == '\n' || c == '\r' {
                    break;
                }
                self.next_char();
            }
        }
        if !matches!(self.peek(), None | Some('\n') | Some('\r')) {
            return Err(ParseError::SyntaxError {
                message: "a here-document header must end its line".to_string(),
                span: self.error_span(),
            });
        }
        self.consume_line_ending();
        // Commands earlier on the line opened here-documents whose bodies come first.
        self.read_pending_heredoc_bodies()?;
        let expr = self.collect_heredoc_body(&delimiter, strip_tabs, quoted)?;
        Ok((expr, strip_tabs, quoted))
    }

    /// Parse a heredoc: <<DELIM ... DELIM or <<'DELIM' ... DELIM or <<-DELIM ... DELIM
    pub(crate) fn parse_heredoc_expr(&mut self) -> Result<Expr, ParseError> {
        self.next_char(); // <
        self.next_char(); // <
        let (expr, _, _) = self.parse_heredoc_inner()?;
        Ok(expr)
    }

    /// Read the rest of the current line (for heredoc delimiter matching).
    pub(crate) fn read_line_content(&self) -> String {
        let start = self.pos;
        let mut end = self.pos;
        while end < self.input.len() {
            let c = self.input[end];
            if c == '\n' || c == '\r' {
                break;
            }
            end += 1;
        }
        self.input[start..end].iter().collect()
    }

    pub(crate) fn parse_number_literal(&mut self) -> Result<Expr, ParseError> {
        let start = self.pos;
        let mut val_str = String::new();
        if self.peek() == Some('-') {
            val_str.push(self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                span: self.error_span(),
            })?);
        }

        let mut last_was_underscore = false;
        let mut has_dot = false;
        let mut has_exp = false;

        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                last_was_underscore = false;
                val_str.push(self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                    span: self.error_span(),
                })?);
            } else if c == '_' {
                self.next_char(); // skip underscores
                last_was_underscore = true;
            } else if c == '.' && !has_dot && !has_exp {
                has_dot = true;
                val_str.push(self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                    span: self.error_span(),
                })?);
            } else if (c == 'e' || c == 'E') && !has_exp {
                has_exp = true;
                val_str.push(self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                    span: self.error_span(),
                })?);
                if let Some(next_c) = self.peek()
                    && (next_c == '+' || next_c == '-')
                {
                    val_str.push(self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                        span: self.error_span(),
                    })?);
                }
            } else {
                break;
            }
        }

        if last_was_underscore {
            return Err(ParseError::SyntaxError {
                message: "Trailing underscore in number literal".to_string(),
                span: self.error_span(),
            });
        }

        // Duration suffixes for `sleep` etc.: ms, s, m, h — must be checked before size suffixes
        // because `m` is ambiguous (mebibytes vs minutes) and `ms` would otherwise be
        // mis-parsed as size `M` + leftover `s`.
        // Valid units (case-insensitive): ms, s, m, h
        let mut raw_suffix = String::new();
        let mut look = self.pos;
        while look < self.input.len() && self.input[look].is_ascii_alphabetic() {
            raw_suffix.push(self.input[look]);
            look += 1;
        }

        if !raw_suffix.is_empty() {
            let lower = raw_suffix.to_ascii_lowercase();
            // Duration literals: 5ms, 10s, 2m, 1h — return as string so `sleep`'s
            // parse_duration can handle them uniformly (avoids size/duration conflict).
            if matches!(lower.as_str(), "ms" | "s" | "m" | "h") {
                for _ in 0..raw_suffix.len() {
                    self.next_char();
                }
                let lit = format!("{}{}", val_str, raw_suffix);
                return Ok(Expr::String(vec![StringPart::unquoted(lit)]));
            }
        }

        if raw_suffix.is_empty() {
            if has_dot || has_exp {
                let f = val_str
                    .parse::<f64>()
                    .map_err(|e| ParseError::SyntaxError {
                        message: format!("Invalid float: {}", e),
                        span: self.error_span(),
                    })?;
                return Ok(Expr::Float(f));
            } else {
                let i = val_str
                    .parse::<i64>()
                    .map_err(|e| ParseError::SyntaxError {
                        message: format!("Invalid integer: {}", e),
                        span: self.error_span(),
                    })?;
                return Ok(Expr::Int(i));
            }
        }

        let lower = raw_suffix.to_ascii_lowercase();
        // Try longest valid prefix of raw_suffix.
        let mut matched: Option<(usize, i64)> = None;
        for len in (1..=raw_suffix.len()).rev() {
            let cand = &lower[..len];
            let factor = match cand {
                "b" => Some(1_i64),
                "kb" => Some(1_000),
                "mb" => Some(1_000_000),
                "gb" => Some(1_000_000_000),
                "tb" => Some(1_000_000_000_000),
                "pb" => Some(1_000_000_000_000_000),
                "eb" => Some(1_000_000_000_000_000_000),
                "kib" => Some(1_024),
                "mib" => Some(1_048_576),
                "gib" => Some(1_073_741_824),
                "tib" => Some(1_099_511_627_776),
                "pib" => Some(1_125_899_906_842_624),
                "eib" => Some(1_152_921_504_606_846_976),
                "k" => Some(1_024),
                "m" => Some(1_048_576),
                "g" => Some(1_073_741_824),
                "t" => Some(1_099_511_627_776),
                "p" => Some(1_125_899_906_842_624),
                "e" => Some(1_152_921_504_606_846_976),
                _ => None,
            };
            if let Some(f) = factor {
                matched = Some((len, f));
                break;
            }
        }

        if let Some((consumed, factor)) = matched {
            // Consume only the matched prefix, leave remainder for next token.
            for _ in 0..consumed {
                self.next_char();
            }
            if has_dot || has_exp {
                let f = val_str
                    .parse::<f64>()
                    .map_err(|e| ParseError::SyntaxError {
                        message: format!("Invalid float: {}", e),
                        span: self.error_span(),
                    })?;
                let scaled = f * factor as f64;
                if scaled.is_infinite() || scaled.is_nan() {
                    return Err(ParseError::SyntaxError {
                        message: format!(
                            "Size literal overflow: {}{} exceeds representable range",
                            val_str,
                            &raw_suffix[..consumed]
                        ),
                        span: self.error_span_from(start),
                    });
                }
                // If scaled value is integral and fits in i64, return Int for type stability.
                if scaled.fract() == 0.0 && scaled >= i64::MIN as f64 && scaled <= i64::MAX as f64 {
                    return Ok(Expr::Int(scaled as i64));
                }
                return Ok(Expr::Float(scaled));
            } else {
                let i = val_str
                    .parse::<i64>()
                    .map_err(|e| ParseError::SyntaxError {
                        message: format!("Invalid integer: {}", e),
                        span: self.error_span(),
                    })?;
                let scaled = i
                    .checked_mul(factor)
                    .ok_or_else(|| ParseError::SyntaxError {
                        message: format!(
                            "Size literal overflow: {}{} ({} * {}) exceeds i64",
                            val_str,
                            &raw_suffix[..consumed],
                            i,
                            factor
                        ),
                        span: self.error_span_from(start),
                    })?;
                return Ok(Expr::Int(scaled));
            }
        }

        // No valid prefix — consume entire contiguous alphabetic run to report a clear error.
        for _ in 0..raw_suffix.len() {
            self.next_char();
        }
        Err(ParseError::SyntaxError {
            message: format!(
                "Unknown size suffix '{}' after number. Valid units: B, KB (1000), MB, GB, TB, PB, EB and KiB (1024), MiB, GiB, TiB, PiB, EiB, or shorthand K/M/G/T/P/E (1024-based). Use no space, e.g., 100KB or 1.5MiB, or plain bytes like 1_000_000",
                raw_suffix
            ),
            span: self.error_span_from(start),
        })
    }
}
