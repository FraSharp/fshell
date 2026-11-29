// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use super::Closer;
use crate::span::{SourceFile, Span, SpanRange};
use crate::syntax::{SyntaxClass, SyntaxSpan};
use crate::{ParseError, Parser};
use std::sync::Arc;

impl Parser {
    pub fn new(input: &str) -> Self {
        let chars: Vec<char> = input.chars().collect();
        let mut byte_offsets = Vec::with_capacity(chars.len() + 1);
        let mut offset = 0usize;
        for c in &chars {
            byte_offsets.push(offset);
            offset += c.len_utf8();
        }
        byte_offsets.push(offset);
        Parser {
            input: chars,
            byte_offsets,
            pos: 0,
            redirect_mode: false,
            cmd_arg_mode: false,
            value_context: false,
            record_context: false,
            redirection_may_follow: false,
            bool_ops: false,
            statement_terminator: '}',
            recursion_depth: std::cell::Cell::new(0),
            pending_heredocs: Vec::new(),
            heredoc_bodies: Vec::new(),
            saw_native_construct: false,
            saw_posix_construct: false,
            source: None,
            syntax: None,
        }
    }

    /// Record the role of each word the parse consumes, for
    /// [`Parser::take_syntax`].
    pub fn recording_syntax(mut self) -> Self {
        self.syntax = Some(Vec::new());
        self
    }

    /// The roles recorded so far, in source order. Words an abandoned
    /// alternative consumed are not among them.
    pub fn take_syntax(&mut self) -> Vec<SyntaxSpan> {
        let mut spans = self.syntax.take().unwrap_or_default();
        spans.sort_by_key(|span| span.range.offset());
        spans
    }

    /// Give the characters `start..end` the role `class`.
    pub(crate) fn note_syntax(&mut self, start: usize, end: usize, class: SyntaxClass) {
        if start >= end {
            return;
        }
        let from = self.byte_offset(start);
        let to = self.byte_offset(end);
        if let Some(spans) = self.syntax.as_mut() {
            spans.push(SyntaxSpan::new(SpanRange::new(from, to - from), class));
        }
    }

    /// Move the cursor back to `pos`, forgetting what was recorded past it:
    /// the text there is about to be parsed again.
    pub(crate) fn rewind(&mut self, pos: usize) {
        self.pos = pos;
        let from = self.byte_offset(pos);
        if let Some(spans) = self.syntax.as_mut() {
            spans.retain(|span| span.range.offset() < from);
        }
    }

    /// Attach the file this parse came from, so every AST span carries it.
    pub fn with_source(mut self, source: Arc<SourceFile>) -> Self {
        self.source = Some(source);
        self
    }

    /// A span of the parsed source. Without a source the result is detached
    /// and renders without a snippet.
    pub(crate) fn ast_span(&self, range: SpanRange) -> Span {
        match &self.source {
            Some(source) => Span::new(Arc::clone(source), range),
            None => Span {
                source: crate::span::SpanSource::Detached,
                range,
            },
        }
    }

    /// The `chars` characters at `at`: where a quote or delimiter was opened.
    pub(crate) fn mark(&self, at: usize, chars: usize) -> Option<Span> {
        let from = self.byte_offset(at.min(self.input.len()));
        let to = self.byte_offset((at + chars).min(self.input.len()));
        Some(self.ast_span(SpanRange::new(from, to.saturating_sub(from))))
    }

    pub(crate) fn ast_span_from(&self, start: usize) -> Span {
        self.ast_span(self.span_from(start))
    }

    /// A parse error's location. It carries the parse's source like any AST
    /// span, so the conversion to a diagnostic needs no second source.
    pub(crate) fn error_span(&self) -> Span {
        self.ast_span(self.current_span())
    }

    pub(crate) fn error_span_from(&self, start: usize) -> Span {
        self.ast_span_from(start)
    }

    /// Whether parsing consumed a construct that only the native grammar owns.
    ///
    /// The engine router uses this to keep a failed native parse from being
    /// reinterpreted as POSIX: `let x = 1` and a later POSIX loop is a native
    /// script with a POSIX-only construct in it, not a POSIX script whose
    /// `let` happens to be a command.
    pub fn saw_native_construct(&self) -> bool {
        self.saw_native_construct
    }

    /// Whether the parse rejected POSIX syntax.
    ///
    /// The engine router uses this to tell a failure the POSIX parser owns
    /// from a native one: an incomplete POSIX construct is reported by the
    /// POSIX parser, which can name the keyword the input is missing.
    pub fn saw_posix_construct(&self) -> bool {
        self.saw_posix_construct
    }

    /// Whether `keyword` follows from `from` as a POSIX continuation, before
    /// any native block opener.
    ///
    /// A POSIX `for` list (`for i in 1 2; do …`) is not a native iterable,
    /// and a POSIX `if`/`while` condition is a shell command list where native
    /// expects an expression, so the parser fails before the `{` check. This
    /// lookahead lets it name the POSIX shape instead of reporting a malformed
    /// condition. POSIX puts the keyword after a command-list separator, so a
    /// bare word `do` in an expression is not a continuation; a `{` first
    /// means the keyword would be inside a native block.
    pub(crate) fn posix_keyword_follows(&self, from: usize, keyword: &str) -> bool {
        let separator = |c: &char| c.is_whitespace() || *c == ';';
        let mut after_separator = false;
        let mut start = from;
        while start < self.input.len() {
            match self.input[start] {
                '{' => return false,
                ';' | '\n' | '\r' => {
                    after_separator = true;
                    start += 1;
                }
                c if separator(&c) => start += 1,
                _ => {
                    let end = self.input[start..]
                        .iter()
                        .position(|c| separator(c) || *c == '{')
                        .map_or(self.input.len(), |len| start + len);
                    if after_separator && self.input[start..end].iter().copied().eq(keyword.chars())
                    {
                        return true;
                    }
                    after_separator = false;
                    start = end;
                }
            }
        }
        false
    }

    /// Whether the cursor sits on a POSIX control-flow continuation
    /// (`; then`, `; do`, or the bare keyword) rather than a native block.
    ///
    /// The native `if`/`for`/`while` parsers expect `{` here. Recognizing the
    /// POSIX shape lets them say how to wrap the block instead of reporting a
    /// bare missing brace.
    pub(crate) fn at_posix_continuation(&self, keyword: &str) -> bool {
        let mut p = self.pos;
        while p < self.input.len() && self.input[p].is_whitespace() {
            p += 1;
        }
        if p < self.input.len() && self.input[p] == ';' {
            p += 1;
            while p < self.input.len() && self.input[p].is_whitespace() {
                p += 1;
            }
        }
        let end = p + keyword.chars().count();
        if end > self.input.len() || !self.input[p..end].iter().copied().eq(keyword.chars()) {
            return false;
        }
        end == self.input.len() || !(self.input[end].is_alphanumeric() || self.input[end] == '_')
    }

    pub(crate) fn peek(&self) -> Option<char> {
        if self.pos < self.input.len() {
            Some(self.input[self.pos])
        } else {
            None
        }
    }

    pub(crate) fn next_char(&mut self) -> Option<char> {
        if self.pos < self.input.len() {
            let c = self.input[self.pos];
            self.pos += 1;
            Some(c)
        } else {
            None
        }
    }

    pub(crate) fn is_eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    /// Parse an escape sequence inside a double-quoted string literal.
    ///
    /// Following the POSIX/Bash double-quote convention, backslashes retain
    /// special escape meaning only before `"`, `\`, `$`, `` ` ``, `{`, `}`,
    /// and newline (line continuation). All other sequences (`\n`, `\t`, `\r`,
    /// `\0`, `\x`, `\u`, `\.`, `\d`, etc.) preserve the backslash verbatim so
    /// scripts, regexes, and arguments passed to external tools (Python, grep,
    /// sed, awk) are not corrupted.
    pub(crate) fn parse_escape_seq(&mut self) -> Result<String, ParseError> {
        match self.next_char() {
            Some('\\') => Ok("\\".to_string()),
            Some('"') => Ok("\"".to_string()),
            Some('$') => Ok("$".to_string()),
            Some('`') => Ok("`".to_string()),
            Some('{') => Ok("{".to_string()),
            Some('}') => Ok("}".to_string()),
            Some('\r') => {
                if self.peek() == Some('\n') {
                    self.next_char();
                }
                Ok(String::new())
            }
            Some('\n') => Ok(String::new()),
            Some(other) => Ok(format!("\\{}", other)),
            None => Err(ParseError::UnexpectedEof {
                span: self.error_span(),
            }),
        }
    }
}

impl Parser {
    /// Byte offset for a char index (clamped to end-of-input).
    pub(crate) fn byte_offset(&self, char_pos: usize) -> usize {
        self.byte_offsets
            .get(char_pos)
            .copied()
            .unwrap_or_else(|| self.byte_offsets.last().copied().unwrap_or(0))
    }

    pub(crate) fn current_span(&self) -> SpanRange {
        let start = self.byte_offset(self.pos);
        let end = self.byte_offset(self.pos + 1);
        // A caret span is at least one byte, but at end of input it collapses
        // to the end offset instead of pointing one byte past the source.
        let len = end
            .saturating_sub(start)
            .max(1)
            .min(self.byte_offset(self.input.len()).saturating_sub(start));
        SpanRange::new(start, len)
    }

    /// The last visible character, where an error about the input ending
    /// early can point at something the reader sees.
    pub(crate) fn end_span(&self) -> SpanRange {
        let last = self
            .input
            .iter()
            .rposition(|c| !c.is_whitespace())
            .unwrap_or(0);
        let start = self.byte_offset(last);
        let end = self.byte_offset((last + 1).min(self.input.len()));
        SpanRange::new(start, end.saturating_sub(start))
    }

    /// The text from `start` to the cursor, without the whitespace the parser
    /// skipped on either side of it.
    pub(crate) fn span_from(&self, start: usize) -> SpanRange {
        let end = self.pos.min(self.input.len());
        let mut first = start.min(end);
        while first < end && self.input[first].is_whitespace() {
            first += 1;
        }
        let mut last = end;
        while last > first && self.input[last - 1].is_whitespace() {
            last -= 1;
        }
        let from = self.byte_offset(first);
        let to = self.byte_offset(last);
        SpanRange::new(from, to.saturating_sub(from))
    }

    pub(crate) fn skip_whitespace(&mut self) {
        while let Some(c) = self.peek() {
            // A here-document body starts after the newline that ends the
            // command line, so while a header is pending the newline is a
            // boundary, not whitespace.
            if !self.pending_heredocs.is_empty() && (c == '\n' || c == '\r') {
                break;
            }
            if c.is_whitespace() {
                self.next_char();
            } else if c == '\\'
                && self.pos + 1 < self.input.len()
                && (self.input[self.pos + 1] == '\n' || self.input[self.pos + 1] == '\r')
            {
                self.next_char(); // skip '\'
                if self.peek() == Some('\r') {
                    self.next_char();
                }
                if self.peek() == Some('\n') {
                    self.next_char();
                }
            } else {
                break;
            }
        }
    }

    pub(crate) fn skip_horizontal_whitespace(&mut self) {
        while let Some(c) = self.peek() {
            if c == ' ' || c == '\t' {
                self.next_char();
            } else if c == '\\'
                && self.pos + 1 < self.input.len()
                && (self.input[self.pos + 1] == '\n' || self.input[self.pos + 1] == '\r')
            {
                self.next_char(); // skip '\'
                if self.peek() == Some('\r') {
                    self.next_char();
                }
                if self.peek() == Some('\n') {
                    self.next_char();
                }
            } else {
                break;
            }
        }
    }

    pub(crate) fn expect(&mut self, expected: char) -> Result<(), ParseError> {
        self.skip_whitespace();
        let start = self.pos;
        match self.next_char() {
            Some(c) if c == expected => Ok(()),
            Some(c) => Err(ParseError::ExpectedChar {
                expected,
                found: c,
                span: self.error_span_from(start),
            }),
            None => Err(ParseError::Incomplete {
                construct: crate::validator::char_hint(expected),
                message: format!("expected `{expected}`, found the end of the input"),
                span: self.ast_span(self.end_span()),
                closer: Closer::new(expected.to_string(), None),
            }),
        }
    }

    pub(crate) fn expect_str(&mut self, s: &str) -> Result<(), ParseError> {
        self.skip_whitespace();
        let start = self.pos;
        for expected_c in s.chars() {
            match self.next_char() {
                Some(c) if c == expected_c => {}
                Some(c) => {
                    return Err(ParseError::ExpectedToken {
                        expected: format!("`{s}`"),
                        found: format!("`{c}`"),
                        span: self.error_span_from(start),
                    });
                }
                None => {
                    return Err(ParseError::UnexpectedEof {
                        span: self.error_span(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Consume `token` at the cursor without requiring a word boundary.
    pub(crate) fn match_token(&mut self, token: &str) -> bool {
        self.skip_whitespace();
        let mut temp_pos = self.pos;
        for expected in token.chars() {
            if temp_pos >= self.input.len() || self.input[temp_pos] != expected {
                return false;
            }
            temp_pos += 1;
        }
        self.pos = temp_pos;
        true
    }

    pub(crate) fn match_keyword(&mut self, kw: &str) -> bool {
        self.skip_whitespace();
        let mut temp_pos = self.pos;
        for expected_c in kw.chars() {
            if temp_pos >= self.input.len() || self.input[temp_pos] != expected_c {
                return false;
            }
            temp_pos += 1;
        }
        // Verify keyword boundary (not part of a larger identifier)
        if temp_pos < self.input.len()
            && (self.input[temp_pos].is_alphanumeric() || self.input[temp_pos] == '_')
        {
            return false;
        }
        let start = self.pos;
        self.pos = temp_pos;
        self.note_syntax(start, temp_pos, SyntaxClass::Keyword);
        true
    }

    pub(crate) fn peek_identifier(&self) -> Option<String> {
        let mut pos = self.pos;
        // Skip whitespace in local pos
        while pos < self.input.len() && self.input[pos].is_whitespace() {
            pos += 1;
        }
        if pos >= self.input.len() {
            return None;
        }
        let first = self.input[pos];
        // Identifiers must not start with a digit
        if first.is_ascii_digit() {
            return None;
        }
        // If it starts with '-' followed by a digit, it is a number
        if first == '-' && pos + 1 < self.input.len() && self.input[pos + 1].is_ascii_digit() {
            return None;
        }

        let mut name = String::new();
        while pos < self.input.len() {
            let c = self.input[pos];
            if c.is_alphanumeric() || c == '_' || c == '-' {
                name.push(c);
                pos += 1;
            } else {
                break;
            }
        }
        if name.is_empty() { None } else { Some(name) }
    }

    /// The name after a `$`: one digit for a positional parameter (`$10` is
    /// `$1` then `0`), otherwise letters, digits and underscores not starting
    /// with a digit. A `-` ends the name: `$name-x` is `$name` then `-x`.
    pub(crate) fn parse_variable_name(&mut self) -> Option<String> {
        let first = self.peek()?;
        if first.is_ascii_digit() {
            self.next_char();
            return Some(first.to_string());
        }
        if !(first.is_alphabetic() || first == '_') {
            return None;
        }
        let mut name = String::new();
        while let Some(c) = self.peek().filter(|c| c.is_alphanumeric() || *c == '_') {
            name.push(c);
            self.next_char();
        }
        Some(name)
    }

    pub(crate) fn parse_identifier(&mut self) -> Result<String, ParseError> {
        self.skip_whitespace();
        if self.is_eof() {
            return Err(ParseError::UnexpectedEof {
                span: self.error_span(),
            });
        }
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                name.push(self.next_char().ok_or_else(|| ParseError::UnexpectedEof {
                    span: self.error_span(),
                })?);
            } else {
                break;
            }
        }
        if name.is_empty() {
            let found = self
                .peek()
                .map(|c| format!("`{c}`"))
                .unwrap_or_else(|| "the end of the input".to_string());
            return Err(ParseError::ExpectedToken {
                expected: "a name".to_string(),
                found,
                span: self.error_span(),
            });
        }
        Ok(name)
    }

    /// Check if the current position (which is `{`) starts a brace expansion pattern.
    /// Scans ahead without consuming input.
    pub(crate) fn is_brace_expansion(&self) -> bool {
        let mut pos = self.pos + 1; // skip {
        let mut depth = 1u32;
        let mut has_comma_or_range = false;
        while pos < self.input.len() {
            match self.input[pos] {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                ',' => has_comma_or_range = true,
                ':' if depth == 1 => {
                    // A colon before any comma/range means map literal, not brace expansion.
                    // But we need to check if we're at depth 1 (not inside nested braces)
                    return false;
                }
                _ => {}
            }
            // Check for ".." range pattern
            if !has_comma_or_range
                && pos + 1 < self.input.len()
                && self.input[pos] == '.'
                && self.input[pos + 1] == '.'
            {
                has_comma_or_range = true;
                pos += 1; // skip second .
            }
            pos += 1;
        }
        has_comma_or_range
    }
}
