// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::ast::*;
use crate::span::Span;
use std::sync::Arc;
use thiserror::Error;

pub mod expr;
pub mod lexer;
pub mod stmt;

/// Parse error with detailed line/column information.
#[derive(Error, Debug, Clone, PartialEq)]
pub enum ParseError {
    #[error("unexpected end of input")]
    UnexpectedEof { span: Span },

    /// The input ended inside a construct that a continuation can complete.
    ///
    /// Unlike [`ParseError::UnexpectedEof`], this carries the construct's name
    /// so the editor can tell the user what it is waiting for, and so
    /// [`crate::validate_input`] can classify completeness without scanning the
    /// text a second time.
    #[error("{message}")]
    Incomplete {
        construct: &'static str,
        message: String,
        span: Span,
        /// What would complete the construct, when the parser knows. Boxed:
        /// a parse error is returned through every level of the parser, so
        /// its size is paid on each.
        closer: Option<Box<Closer>>,
    },

    #[error("expected `{expected}`, found `{found}`")]
    ExpectedChar {
        expected: char,
        found: char,
        span: Span,
    },

    #[error("expected {expected}, found {found}")]
    ExpectedToken {
        expected: String,
        found: String,
        span: Span,
    },

    /// `f()`: a call written with parentheses, which hold an expression.
    #[error("expected an expression, found `)`")]
    EmptyParentheses { span: Span },

    /// `[1, 2,, 3]`: a comma with no element before it.
    #[error("expected an expression, found `,`")]
    ExtraComma { span: Span },

    #[error("{message}")]
    SyntaxError { message: String, span: Span },

    /// A `{` inside a double-quoted string that does not hold an expression
    /// closed by `}`.
    #[error("unclosed `{{` in a string")]
    UnclosedInterpolation { span: Span },
}

/// The text that finishes an unfinished construct at the end of the input,
/// and where the construct was opened.
#[derive(Debug, Clone, PartialEq)]
pub struct Closer {
    pub text: String,
    pub opened: Option<Span>,
}

impl Closer {
    pub(crate) fn new(text: String, opened: Option<Span>) -> Option<Box<Self>> {
        Some(Box::new(Self { text, opened }))
    }
}

impl ParseError {
    /// Convert to the user-visible diagnostic.
    ///
    /// An unfinished construct points at where it was opened and offers the
    /// text that closes it, inserted at the end of the input. A detached span
    /// produces no label.
    pub fn diagnostic(&self) -> crate::diagnostic::Diagnostic {
        use crate::diagnostic::{Applicability, Code, Diagnostic, Edit, Fix, Label};
        use crate::span::SpanRange;
        let code = match self {
            ParseError::UnexpectedEof { .. } | ParseError::Incomplete { .. } => Code::UnexpectedEof,
            ParseError::ExpectedChar { .. } => Code::ExpectedChar,
            ParseError::ExpectedToken { .. }
            | ParseError::EmptyParentheses { .. }
            | ParseError::ExtraComma { .. } => Code::ExpectedToken,
            ParseError::SyntaxError { .. } | ParseError::UnclosedInterpolation { .. } => {
                Code::SyntaxError
            }
        };
        let mut diagnostic = Diagnostic::engine(code, self.to_string());
        let span = self.span();
        let Some(source) = span.source() else {
            return diagnostic;
        };
        let at = |span: &Span| {
            Label::new(
                Arc::clone(source),
                SpanRange::new(span.offset(), span.len()),
            )
        };
        let help = match self {
            ParseError::Incomplete { closer, .. } => {
                let opened = closer.as_ref().and_then(|closer| closer.opened.as_ref());
                match opened.filter(|opened| opened.source() == Some(source)) {
                    Some(opened) => {
                        let opener = source.slice(SpanRange::new(opened.offset(), opened.len()));
                        let label = at(opened);
                        diagnostic = diagnostic.with_label(match opener {
                            Some(opener) => {
                                label.with_text(format!("this `{opener}` is never closed"))
                            }
                            None => label,
                        });
                    }
                    None => diagnostic = diagnostic.with_label(at(&span)),
                }
                if let Some(Closer { text: closing, .. }) = closer.as_deref() {
                    let text = source.source_text();
                    let end = source.text().first_offset() + text.trim_end().len();
                    let shown = closing.trim_start_matches('\n');
                    diagnostic = diagnostic.with_fix(Fix::new(
                        format!("add `{shown}` to close it"),
                        Applicability::MaybeIncorrect,
                        vec![Edit {
                            source: Arc::clone(source),
                            range: SpanRange::new(end, 0),
                            replacement: closing.clone(),
                        }],
                    ));
                }
                return diagnostic;
            }
            ParseError::UnclosedInterpolation { .. } => {
                return diagnostic
                    .with_label(at(&span).with_text("this starts an interpolation"))
                    .with_help("for a literal brace, write `{{` or use single quotes");
            }
            ParseError::UnexpectedEof { .. } => Some(
                "the input ends in the middle of an expression: finish it, or remove the dangling operator",
            ),
            ParseError::EmptyParentheses { .. } => {
                Some("a function is called by name, with its arguments after it: `f` or `f arg`")
            }
            ParseError::ExtraComma { .. } => Some("remove the extra `,`"),
            ParseError::ExpectedChar { .. }
            | ParseError::ExpectedToken { .. }
            | ParseError::SyntaxError { .. } => None,
        };
        diagnostic = diagnostic.with_label(at(&span));
        match help {
            Some(help) => diagnostic.with_help(help),
            None => diagnostic,
        }
    }

    /// Record where the construct `closing` would finish was opened, unless a
    /// nested construct already said where it was.
    pub(crate) fn opened_at(mut self, at: Option<Span>, closing: char) -> Self {
        if let ParseError::Incomplete {
            closer: Some(closer),
            ..
        } = &mut self
            && closer.opened.is_none()
            && closer.text.len() == closing.len_utf8()
            && closer.text.starts_with(closing)
        {
            closer.opened = at;
        }
        self
    }

    pub fn span(&self) -> crate::span::Span {
        match self {
            ParseError::UnexpectedEof { span }
            | ParseError::Incomplete { span, .. }
            | ParseError::ExpectedChar { span, .. }
            | ParseError::ExpectedToken { span, .. }
            | ParseError::EmptyParentheses { span }
            | ParseError::ExtraComma { span }
            | ParseError::SyntaxError { span, .. }
            | ParseError::UnclosedInterpolation { span } => span.clone(),
        }
    }
}

impl From<ParseError> for crate::diagnostic::Diagnostic {
    fn from(error: ParseError) -> Self {
        error.diagnostic()
    }
}

pub struct Parser {
    input: Vec<char>,
    /// Byte offset of each `input[i]` (plus a final entry for end-of-input).
    /// Spans are byte offsets, while `pos` counts chars, so spans
    /// must be translated or diagnostics mis-point on non-ASCII input.
    byte_offsets: Vec<usize>,
    pos: usize,
    /// When true, `>` is not treated as an infix operator (BinOp::Gt),
    /// allowing it to be used for output redirection at the pipeline level.
    redirect_mode: bool,
    /// When true, bare symbols like `=`, `!=`, `!`, `[`, `]` are parsed as string literals.
    cmd_arg_mode: bool,
    /// When true, we are parsing a subsequent stage of a pipeline (after the first stage),
    /// which allows keywords like `hash` to be parsed as pipeline stages instead of commands.
    is_subsequent_stage: bool,
    /// When true, `&&`/`||` are boolean operators inside the expression. They are
    /// only enabled in value/condition contexts (right-hand sides, `if`/`while`
    /// conditions, ...); at statement level they keep their shell meaning of
    /// chaining on the previous command's exit status.
    bool_ops: bool,
    /// When true, bracketed subexpressions are value expressions: a bare word
    /// names a field or variable rather than a command. Set while parsing a
    /// `map` projection, where `(cpu / 100.0)` must compute, not execute.
    value_context: bool,
    /// When true, a bare name is read against a record: it may name one of the
    /// record's fields, so it keeps its location for a check of that field.
    /// Set while parsing a `filter` condition or a `map` projection.
    record_context: bool,
    /// The character that ends the statement list currently being parsed. `}`
    /// for a block; `)` while parsing a `$(...)` statement list.
    statement_terminator: char,
    recursion_depth: std::cell::Cell<usize>,
    /// Here-document headers on the command line being parsed, in source order.
    /// A here-document body starts after the newline that ends the line, so a
    /// pending header makes that newline a command-line boundary.
    pending_heredocs: Vec<PendingHeredoc>,
    /// Bodies read so far, in header order. They are attached to their stages
    /// once the whole input is parsed, when the AST is available to walk.
    heredoc_bodies: Vec<Expr>,
    /// Whether a native-only construct was consumed while parsing. A failed
    /// parse with this set is a native error, not an invitation to reinterpret
    /// the whole input as POSIX.
    saw_native_construct: bool,
    /// The file the spans of this parse belong to. `None` produces detached
    /// spans: a caller that knows the origin supplies it with `with_source`.
    source: Option<std::sync::Arc<crate::span::SourceFile>>,
    /// The roles given to words so far, when the caller asked for them with
    /// `recording_syntax`.
    syntax: Option<Vec<crate::syntax::SyntaxSpan>>,
}

/// A `<<DELIM` / `<<-DELIM` header whose body has not been read yet.
#[derive(Clone)]
pub(crate) struct PendingHeredoc {
    delimiter: String,
    strip_tabs: bool,
    quoted: bool,
}

/// A complete snapshot of the parser's mutable state at a point in the input.
///
/// Speculative parsing is unavoidable in a shell grammar (`NAME=value cmd` and
/// an expression that turns out to be a pipeline both need a decision after
/// reading ahead). Rewinding only `pos` is never sufficient: parsing can queue
/// here-document headers, read here-document bodies, flip parse modes and
/// record native intent. Restoring a checkpoint puts *all* of that back, so a
/// lookahead can never leak state into the real parse.
pub(crate) struct ParserCheckpoint {
    pos: usize,
    redirect_mode: bool,
    cmd_arg_mode: bool,
    is_subsequent_stage: bool,
    bool_ops: bool,
    value_context: bool,
    record_context: bool,
    statement_terminator: char,
    recursion_depth: usize,
    pending_heredocs: Vec<PendingHeredoc>,
    heredoc_bodies: Vec<Expr>,
    saw_native_construct: bool,
}

impl Parser {
    pub(crate) fn checkpoint(&self) -> ParserCheckpoint {
        ParserCheckpoint {
            pos: self.pos,
            redirect_mode: self.redirect_mode,
            cmd_arg_mode: self.cmd_arg_mode,
            is_subsequent_stage: self.is_subsequent_stage,
            bool_ops: self.bool_ops,
            value_context: self.value_context,
            record_context: self.record_context,
            statement_terminator: self.statement_terminator,
            recursion_depth: self.recursion_depth.get(),
            pending_heredocs: self.pending_heredocs.clone(),
            heredoc_bodies: self.heredoc_bodies.clone(),
            saw_native_construct: self.saw_native_construct,
        }
    }

    pub(crate) fn restore(&mut self, checkpoint: ParserCheckpoint) {
        self.rewind(checkpoint.pos);
        self.redirect_mode = checkpoint.redirect_mode;
        self.cmd_arg_mode = checkpoint.cmd_arg_mode;
        self.is_subsequent_stage = checkpoint.is_subsequent_stage;
        self.bool_ops = checkpoint.bool_ops;
        self.value_context = checkpoint.value_context;
        self.record_context = checkpoint.record_context;
        self.statement_terminator = checkpoint.statement_terminator;
        self.recursion_depth.set(checkpoint.recursion_depth);
        self.pending_heredocs = checkpoint.pending_heredocs;
        self.heredoc_bodies = checkpoint.heredoc_bodies;
        self.saw_native_construct = checkpoint.saw_native_construct;
    }
}

pub(crate) const MAX_PARSER_RECURSION: usize = 1024;

pub(crate) struct RecursionGuard {
    depth_ptr: *const std::cell::Cell<usize>,
}

impl RecursionGuard {
    pub(crate) fn new(depth: &std::cell::Cell<usize>, span: Span) -> Result<Self, ParseError> {
        let d = depth.get();
        if d >= MAX_PARSER_RECURSION {
            return Err(ParseError::SyntaxError {
                message: format!(
                    "Expression too deeply nested (recursion limit {MAX_PARSER_RECURSION} exceeded)"
                ),
                span,
            });
        }
        depth.set(d + 1);
        Ok(Self {
            depth_ptr: depth as *const std::cell::Cell<usize>,
        })
    }
}

impl Drop for RecursionGuard {
    fn drop(&mut self) {
        // SAFETY: depth_ptr was derived from a valid &Cell and lives as long as the Parser.
        unsafe {
            let cell = &*self.depth_ptr;
            let d = cell.get();
            cell.set(d.saturating_sub(1));
        }
    }
}

// Standalone helper functions
/// Interpret C-style escape sequences in ANSI-C quoted strings ($'...').
fn parse_ansi_escapes(s: &str, base_span: Span) -> Result<String, ParseError> {
    crate::ansi_c::unescape(s).map_err(|message| ParseError::SyntaxError {
        message,
        span: base_span,
    })
}

/// Drop the trailing line of a block string when it is only indentation.
///
/// Triple-quoted bodies usually put the closing delimiter on its own (possibly
/// indented) line. Without this, `dedent` would leave a stray trailing newline
/// (or an indentation-only final line) in the value.
pub(crate) fn trim_block_tail(content: &mut String) {
    if content.ends_with('\n') {
        content.pop();
    } else if let Some(last_newline) = content.rfind('\n') {
        if content[last_newline + 1..].trim().is_empty() {
            content.truncate(last_newline);
        }
    } else if content.trim().is_empty() {
        content.clear();
    }
}

/// Number of leading whitespace characters in `line`.
fn leading_whitespace_chars(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

/// Drop the first `count` characters of `line`.
///
/// The indent is measured in characters so a uniformly-indented body may mix
/// whitespace of different byte widths (spaces, tabs, `U+3000`, ...) without
/// slicing through a multi-byte character.
fn strip_leading_chars(line: &str, count: usize) -> &str {
    match line.char_indices().nth(count) {
        Some((index, _)) => &line[index..],
        None => "",
    }
}

/// Strip common leading whitespace from all non-empty lines.
///
/// Used by triple-quoted strings, whose documented contract is to dedent the
/// block. Here-documents do not pass through this function: their bodies are
/// data and keep their bytes.
pub(crate) fn dedent(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    let min_indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| leading_whitespace_chars(l))
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|l| {
            if leading_whitespace_chars(l) >= min_indent {
                strip_leading_chars(l, min_indent)
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strip every leading tab from each line, keeping line endings and the final
/// newline exactly as they are.
///
/// `<<-` strips leading tabs whatever the delimiter quoting is: quoting decides
/// whether the body is expanded, never how its indentation is treated.
pub(crate) fn strip_leading_tabs(s: &str) -> String {
    s.split_inclusive('\n')
        .map(|line| line.trim_start_matches('\t'))
        .collect()
}

/// A here-document delimiter scanned from text beginning with `<<`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeredocDelimiter {
    /// Delimiter after quote removal.
    pub delimiter: String,
    /// `<<-`: leading tabs are stripped from body lines and the terminator.
    pub strip_tabs: bool,
    /// Bytes consumed from the start of the input, including trailing blanks.
    pub consumed: usize,
}

/// Scan a here-document header at the start of `input`.
///
/// This is the shared lexical rule for the delimiter word: quote removal,
/// backslash escapes, and the characters that end a word. It returns `None`
/// when the input does not start a here-document (`<<<`, `<<(`, or no delimiter
/// word), so callers can fall back to ordinary tokenization. Expansion is not
/// this function's concern; quoting only matters here for an empty delimiter.
pub fn scan_heredoc_delimiter(input: &str) -> Option<HeredocDelimiter> {
    let mut it = input.char_indices().peekable();
    if it.next().map(|(_, c)| c) != Some('<') || it.next().map(|(_, c)| c) != Some('<') {
        return None;
    }
    let strip_tabs = if it.peek().map(|&(_, c)| c) == Some('-') {
        it.next();
        true
    } else {
        false
    };
    // `<<<` is a here-string and `<<(` is process substitution.
    if matches!(it.peek().map(|&(_, c)| c), Some('<' | '(')) {
        return None;
    }
    while matches!(it.peek().map(|&(_, c)| c), Some(' ' | '\t')) {
        it.next();
    }

    let mut delimiter = String::new();
    let mut quoted = false;
    while let Some(&(_, c)) = it.peek() {
        match c {
            '\'' => {
                quoted = true;
                it.next();
                loop {
                    let (_, ch) = it.next()?;
                    if ch == '\'' {
                        break;
                    }
                    delimiter.push(ch);
                }
            }
            '"' => {
                quoted = true;
                it.next();
                loop {
                    let (_, ch) = it.next()?;
                    match ch {
                        '"' => break,
                        '\\' => match it.peek().map(|&(_, c)| c) {
                            Some(n @ ('"' | '\\' | '$' | '`')) => {
                                it.next();
                                delimiter.push(n);
                            }
                            _ => delimiter.push('\\'),
                        },
                        other => delimiter.push(other),
                    }
                }
            }
            '\\' => {
                quoted = true;
                it.next();
                let (_, ch) = it.next()?;
                delimiter.push(ch);
            }
            c if !c.is_whitespace() && !matches!(c, ';' | '&' | '|' | '<' | '>' | '(' | ')') => {
                delimiter.push(c);
                it.next();
            }
            _ => break,
        }
    }
    if delimiter.is_empty() && !quoted {
        return None;
    }
    while matches!(it.peek().map(|&(_, c)| c), Some(' ' | '\t')) {
        it.next();
    }
    let consumed = it.peek().map(|&(index, _)| index).unwrap_or(input.len());
    Some(HeredocDelimiter {
        delimiter,
        strip_tabs,
        consumed,
    })
}

/// Parse the interpolation markers of a raw string body into `StringPart`s.
///
/// This is the single interpolation grammar shared by triple-quoted strings and
/// heredocs. It understands exactly the same constructs as a double-quoted
/// string body:
///
/// - `${name}` / `${name:modifier}` — parameter expansion (the same grammar as
///   double-quoted strings),
/// - `$name`, `$1`, `$?`, `$#`, `$@`, `$*`, `$$` — variable / special parameters,
/// - `$(pipeline)` — command substitution,
/// - `$((expr))` — arithmetic expansion.
///
/// Bare `{...}` is intentionally *not* interpolation here: triple-quoted strings
/// and heredocs carry raw text (JSON, nginx configs, SQL) where braces are
/// literal. Use double-quoted strings for `{expr}` interpolation, or `<<'EOF'` /
/// `'''...'''` for a fully raw body.
fn parse_string_parts(s: &str, base_span: Span) -> Result<Vec<StringPart>, ParseError> {
    parse_string_parts_inner(s).map_err(|e| ParseError::SyntaxError {
        message: format!("Invalid interpolation: {e}"),
        span: base_span,
    })
}

fn parse_string_parts_inner(s: &str) -> Result<Vec<StringPart>, ParseError> {
    fn flush(parts: &mut Vec<StringPart>, lit: &mut String) {
        if !lit.is_empty() {
            // Body text of a heredoc or `"""…"""`: interpolated, but every
            // character is literal.
            parts.push(StringPart::Lit {
                text: std::mem::take(lit),
                quote: QuoteKind::Double,
            });
        }
    }

    let mut p = Parser::new(s);
    let mut parts: Vec<StringPart> = Vec::new();
    let mut lit = String::new();

    while let Some(c) = p.peek() {
        match c {
            '$' => {
                let next = p.input.get(p.pos + 1).copied();
                match next {
                    Some('{') => {
                        p.next_char(); // '$'
                        flush(&mut parts, &mut lit);
                        let saved = p.cmd_arg_mode;
                        p.cmd_arg_mode = false;
                        let e = p.parse_braced_variable()?;
                        p.cmd_arg_mode = saved;
                        parts.push(StringPart::Expr {
                            expr: Box::new(e),
                            quote: QuoteKind::Double,
                        });
                    }
                    Some('(') => {
                        p.next_char(); // '$'
                        flush(&mut parts, &mut lit);
                        let saved = p.cmd_arg_mode;
                        p.cmd_arg_mode = false;
                        // Arithmetic expansion `$(( ... ))` — try it first and fall
                        // back to command substitution if it does not close.
                        let mut handled = false;
                        if let Some(arithmetic) = p.try_parse_arithmetic_expansion()? {
                            parts.push(StringPart::Expr {
                                expr: Box::new(arithmetic),
                                quote: QuoteKind::Double,
                            });
                            handled = true;
                        }
                        if !handled {
                            let e = p.parse_cmd_substitution()?;
                            parts.push(StringPart::Expr {
                                expr: Box::new(e),
                                quote: QuoteKind::Double,
                            });
                        }
                        p.cmd_arg_mode = saved;
                    }
                    Some(sp) if matches!(sp, '?' | '#' | '@' | '*' | '$') => {
                        p.next_char(); // '$'
                        p.next_char(); // special parameter char
                        flush(&mut parts, &mut lit);
                        parts.push(StringPart::Expr {
                            expr: Box::new(Expr::Variable(sp.to_string())),
                            quote: QuoteKind::Double,
                        });
                    }
                    Some(nc) if nc.is_ascii_alphanumeric() || nc == '_' => {
                        p.next_char(); // '$'
                        let mut name = String::new();
                        while let Some(nc) = p.peek() {
                            if nc.is_ascii_alphanumeric() || nc == '_' {
                                name.push(p.next_char().expect("peeked a character"));
                            } else {
                                break;
                            }
                        }
                        flush(&mut parts, &mut lit);
                        parts.push(StringPart::Expr {
                            expr: Box::new(Expr::Variable(name)),
                            quote: QuoteKind::Double,
                        });
                    }
                    _ => {
                        p.next_char();
                        lit.push('$');
                    }
                }
            }
            // As in a POSIX here-document, a backslash quotes `$`, `` ` `` and
            // itself, joins lines before a newline, and is literal elsewhere.
            '\\' => {
                p.next_char();
                match p.peek() {
                    Some(quoted @ ('$' | '`' | '\\')) => {
                        p.next_char();
                        lit.push(quoted);
                    }
                    Some('\n') => {
                        p.next_char();
                    }
                    _ => lit.push('\\'),
                }
            }
            '`' => {
                flush(&mut parts, &mut lit);
                let e = p.parse_backquote_substitution()?;
                parts.push(StringPart::Expr {
                    expr: Box::new(e),
                    quote: QuoteKind::Double,
                });
            }
            _ => {
                lit.push(p.next_char().expect("peeked a character"));
            }
        }
    }

    flush(&mut parts, &mut lit);
    Ok(parts)
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "Test fixture preconditions and failure assertions intentionally panic"
)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_let() {
        let mut p = Parser::new("let x = 42");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { name, expr, .. } = stmts[0].unpack() {
            assert_eq!(name, "x");
            assert_eq!(expr.unpack(), &Expr::Int(42));
        } else {
            panic!("Expected Stmt::Let");
        }
    }

    #[test]
    fn test_parse_comment() {
        let mut p = Parser::new("# This is a comment statement\nlet x = 42\n# Another comment");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 3);
        if let Stmt::Comment(content) = stmts[0].unpack() {
            assert_eq!(content, " This is a comment statement");
        } else {
            panic!("Expected Stmt::Comment");
        }
        if let Stmt::Let { name, .. } = stmts[1].unpack() {
            assert_eq!(name, "x");
        } else {
            panic!("Expected Stmt::Let");
        }
        if let Stmt::Comment(content) = stmts[2].unpack() {
            assert_eq!(content, " Another comment");
        } else {
            panic!("Expected Stmt::Comment");
        }
    }

    #[test]
    fn test_parse_every() {
        let mut p = Parser::new("every 5s { ls }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Every {
            duration,
            unit,
            body,
        } = stmts[0].unpack()
        {
            assert_eq!(*duration, 5);
            assert_eq!(*unit, TimeUnit::Second);
            assert_eq!(body.len(), 1);
        } else {
            panic!("Expected Stmt::Every");
        }
    }

    #[test]
    fn test_parse_reactive_cell_every() {
        let mut p = Parser::new("$= live = every 10s { ls }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::ReactiveCellEvery {
            name,
            duration,
            unit,
            body,
        } = stmts[0].unpack()
        {
            assert_eq!(name, "live");
            assert_eq!(*duration, 10);
            assert_eq!(*unit, TimeUnit::Second);
            assert_eq!(body.len(), 1);
        } else {
            panic!("Expected Stmt::ReactiveCellEvery");
        }
    }

    #[test]
    fn test_parse_reactive_cell() {
        let mut p = Parser::new("$= live = ls | filter size > 100");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::ReactiveCell { name, pipeline } = stmts[0].unpack() {
            assert_eq!(name, "live");
            assert_eq!(pipeline.stages.len(), 2);
            assert!(matches!(
                pipeline.stages[0],
                PipelineStage::CommandCall { .. }
            ));
            assert!(matches!(pipeline.stages[1], PipelineStage::Filter { .. }));
        } else {
            panic!("Expected Stmt::ReactiveCell");
        }
    }

    #[test]
    fn test_parse_with_caps() {
        let mut p = Parser::new("with caps(fs.read) { ls }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::WithCaps { caps, body } = stmts[0].unpack() {
            assert_eq!(caps.len(), 1);
            assert_eq!(body.len(), 1);
        } else {
            panic!("Expected Stmt::WithCaps");
        }
    }

    #[test]
    fn test_parse_fn_structural() {
        let mut p = Parser::new(
            "fn check(node: {ip: String, status: String, ..rest} as my_alias) { ping }",
        );
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::FnDef { name, params, .. } = stmts[0].unpack() {
            assert_eq!(name, "check");
            assert_eq!(params.len(), 1);
            assert_eq!(params[0].name, "node");
            assert!(matches!(
                params[0].constraint,
                TypeConstraint::Structural { .. }
            ));
        } else {
            panic!("Expected Stmt::FnDef");
        }
    }

    #[test]
    fn test_parse_single_command_and_expression() {
        // Standalone command call should parse as a single-stage Pipeline
        let mut p1 = Parser::new("ls");
        let stmts1 = p1.parse_statements().unwrap();
        assert_eq!(stmts1.len(), 1);
        if let Stmt::Expr(expr) = stmts1[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                assert!(matches!(
                    pipeline.stages[0],
                    PipelineStage::CommandCall { .. }
                ));
            } else {
                panic!("Expected Pipeline expression");
            }
        } else {
            panic!("Expected single command 'ls' to parse as a pipeline");
        }

        // Standalone command call with arguments should parse as a single-stage Pipeline
        let mut p2 = Parser::new("ls Users");
        let stmts2 = p2.parse_statements().unwrap();
        assert_eq!(stmts2.len(), 1);
        if let Stmt::Expr(expr) = stmts2[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "ls");
                    assert_eq!(args.len(), 1);
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression");
            }
        } else {
            panic!("Expected command call with arguments to parse as a pipeline");
        }

        // Standard math expression should NOT parse as a Pipeline
        let mut p3 = Parser::new("1 + 2");
        let stmts3 = p3.parse_statements().unwrap();
        assert_eq!(stmts3.len(), 1);
        if let Stmt::Expr(expr) = stmts3[0].unpack() {
            assert!(!matches!(expr.unpack(), Expr::Pipeline(_)));
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_match_statement() {
        // Match with wildcard and literal patterns
        let mut p = Parser::new("match x { 42 => \"the answer\", _ => \"unknown\" }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Match { arms, .. } = stmts[0].unpack() {
            assert_eq!(arms.len(), 2);
            assert!(matches!(
                arms[0].pattern,
                MatchPattern::Literal(LiteralPattern::Int(42))
            ));
            assert!(matches!(arms[1].pattern, MatchPattern::Wildcard));
        } else {
            panic!("Expected Stmt::Match");
        }
    }

    #[test]
    fn test_parse_match_map_pattern_debug() {
        let mut p = Parser::new("match item { {type: \"file\", name: n} => n, _ => \"other\" }");
        let result = p.parse_statement();
        eprintln!("Result: {:?}", result);
        assert!(result.is_ok(), "Failed: {:?}", result.err());
    }

    #[test]
    fn test_match_pattern_bare_identifier_is_binding() {
        let mut p = Parser::new("match item { {name: n, ..} => n, _ => \"other\" }");
        let stmts = p.parse_statements().unwrap();
        let Stmt::Match { arms, .. } = stmts[0].unpack() else {
            panic!("Expected Stmt::Match");
        };
        let MatchPattern::Map { fields, .. } = &arms[0].pattern else {
            panic!("Expected map pattern, got {:?}", arms[0].pattern);
        };
        assert_eq!(fields.len(), 1);
        assert!(
            matches!(&fields[0].1, MatchPattern::Bind(n) if n == "n"),
            "bare identifier must bind, got {:?}",
            fields[0].1
        );
    }

    #[test]
    fn test_parse_match_map_pattern() {
        let mut p = Parser::new("match item { {type: \"file\", name: n} => n, _ => \"other\" }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Match { arms, .. } = stmts[0].unpack() {
            assert_eq!(arms.len(), 2);
            assert!(matches!(arms[0].pattern, MatchPattern::Map { .. }));
            assert!(matches!(arms[1].pattern, MatchPattern::Wildcard));
        } else {
            panic!("Expected Stmt::Match");
        }
    }

    #[test]
    fn test_parse_unsafe_block() {
        let mut p = Parser::new("unsafe { rm foo }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Unsafe { body } = stmts[0].unpack() {
            assert_eq!(body.len(), 1);
            assert!(matches!(body[0].unpack(), Stmt::Expr(Expr::Spanned { .. })));
        } else {
            panic!("Expected Stmt::Unsafe");
        }
    }

    #[test]
    fn test_parse_unsafe_multiple_stmts() {
        let mut p = Parser::new("unsafe { rm foo; rm bar }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Unsafe { body } = stmts[0].unpack() {
            assert_eq!(body.len(), 2);
        } else {
            panic!("Expected Stmt::Unsafe");
        }
    }

    #[test]
    fn test_parse_unsafe_wrapping_reactive_cell() {
        let mut p = Parser::new("unsafe { $= x = rm foo }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Unsafe { body } = stmts[0].unpack() {
            assert_eq!(body.len(), 1);
            assert!(matches!(body[0].unpack(), Stmt::ReactiveCell { .. }));
        } else {
            panic!("Expected Stmt::Unsafe wrapping Stmt::ReactiveCell");
        }
    }

    #[test]
    fn test_parse_limit_stage() {
        let mut p = Parser::new("ls | limit 5");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 2);
                assert!(matches!(
                    pipeline.stages[0],
                    PipelineStage::CommandCall { .. }
                ));
                if let PipelineStage::Limit { amount } = &pipeline.stages[1] {
                    assert_eq!(amount.unpack(), &Expr::Int(5));
                } else {
                    panic!("Expected PipelineStage::Limit");
                }
            } else {
                panic!("Expected Expr::Pipeline");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_map_literal_hybrid() {
        let mut p = Parser::new("{host: \"localhost\", \"port\": 8080}");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Map(pairs) = expr.unpack() {
                assert_eq!(pairs.len(), 2);
                assert_eq!(pairs[0].0, "host");
                assert_eq!(pairs[1].0, "port");
            } else {
                panic!("Expected Expr::Map");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_string_escape_hex() {
        let mut parser = Parser::new(r#""\x1Bhello""#);
        let expr = parser.parse_expr().unwrap();
        assert_eq!(
            expr.unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: "\\x1Bhello".to_string(),
                quote: QuoteKind::Double,
            }])
        );
    }

    #[test]
    fn test_string_escape_unicode() {
        let mut parser = Parser::new(r#""\u00E9""#);
        let expr = parser.parse_expr().unwrap();
        assert_eq!(
            expr.unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: "\\u00E9".to_string(),
                quote: QuoteKind::Double,
            }])
        );
    }

    #[test]
    fn test_map_key_escape_unicode() {
        let mut parser = Parser::new(r#"{ "\u00E9": 1 }"#);
        let expr = parser.parse_expr().unwrap();
        match expr.unpack() {
            Expr::Map(pairs) => {
                assert_eq!(pairs.len(), 1);
                assert_eq!(pairs[0].0, "\\u00E9");
            }
            _ => panic!("Expected Expr::Map"),
        }
    }

    #[test]
    fn test_string_escape_null() {
        let mut parser = Parser::new(r#""null\0byte""#);
        let expr = parser.parse_expr().unwrap();
        assert_eq!(
            expr.unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: "null\\0byte".to_string(),
                quote: QuoteKind::Double,
            }])
        );
    }

    #[test]
    fn test_string_escape_preserves_unknown() {
        // Unknown/data escapes like \z, \., \s, \n, \t are preserved literally
        // (bash double-quote convention) so regex patterns and scripts pass through.
        use crate::ast::{Expr, StringPart};

        let mut parser = Parser::new(r#""\z""#);
        let result = parser.parse_expr().unwrap();
        assert_eq!(
            result.unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: "\\z".to_string(),
                quote: QuoteKind::Double,
            }])
        );

        // Test \. specifically — common grep use case
        let mut parser2 = Parser::new(r#""\.""#);
        let result2 = parser2.parse_expr().unwrap();
        assert_eq!(
            result2.unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: "\\.".to_string(),
                quote: QuoteKind::Double,
            }])
        );

        // Test \n specifically — python3 -c / grep use case
        let mut parser3 = Parser::new(r#""\n""#);
        let result3 = parser3.parse_expr().unwrap();
        assert_eq!(
            result3.unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: "\\n".to_string(),
                quote: QuoteKind::Double,
            }])
        );
    }

    #[test]
    fn test_string_escape_non_hex_preserved() {
        let mut parser = Parser::new(r#""\xGH""#);
        let result = parser.parse_expr().unwrap();
        assert_eq!(
            result.unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: "\\xGH".to_string(),
                quote: QuoteKind::Double,
            }])
        );
    }

    #[test]
    fn test_ansi_c_quote_unicode_and_octal() {
        // \uXXXX
        let expr = Parser::new(r"$'\u00E9'").parse_expr().unwrap();
        assert_eq!(expr.unpack(), &Expr::AnsiCQuote("\u{00E9}".to_string()));

        // \UXXXXXXXX
        let expr = Parser::new(r"$'\U0001F600'").parse_expr().unwrap();
        assert_eq!(expr.unpack(), &Expr::AnsiCQuote("\u{1F600}".to_string()));

        // \0 is NUL, and octal escapes consume up to three digits (bash parity):
        // \101 == 'A', \102 == 'B'.
        let expr = Parser::new(r"$'\0'").parse_expr().unwrap();
        assert_eq!(expr.unpack(), &Expr::AnsiCQuote("\0".to_string()));
        let expr = Parser::new(r"$'\101\102'").parse_expr().unwrap();
        assert_eq!(expr.unpack(), &Expr::AnsiCQuote("AB".to_string()));

        // A surrogate code point is not a valid char.
        assert!(
            Parser::new(r"$'\uD800'").parse_expr().is_err(),
            "surrogate escape must be rejected"
        );
    }

    #[test]
    fn test_parse_if_else() {
        let mut parser = Parser::new("if true { 1 } else { 2 }");
        let expr = parser.parse_expr().unwrap();
        match expr.unpack() {
            Expr::If {
                condition,
                then_body,
                else_body,
            } => {
                assert_eq!(condition.unpack(), &Expr::Bool(true));
                assert_eq!(then_body.len(), 1);
                assert!(else_body.is_some());
                let else_body = else_body.as_ref().unwrap();
                assert_eq!(else_body.len(), 1);
            }
            _ => panic!("Expected Expr::If, got {:?}", expr),
        }
    }

    #[test]
    fn test_parse_if_else_if() {
        let mut parser = Parser::new("if false { 1 } else if true { 2 } else { 3 }");
        let expr = parser.parse_expr().unwrap();
        match expr.unpack() {
            Expr::If {
                condition,
                then_body,
                else_body,
            } => {
                assert_eq!(condition.unpack(), &Expr::Bool(false));
                assert_eq!(then_body.len(), 1);
                if let Some(else_stmts) = else_body {
                    assert_eq!(else_stmts.len(), 1);
                    if let Stmt::Expr(expr_val) = else_stmts[0].unpack() {
                        if let Expr::If { .. } = expr_val.unpack() {
                            // correct
                        } else {
                            panic!("Expected nested Expr::If");
                        }
                    } else {
                        panic!(
                            "Expected nested Expr::If in else body, got {:?}",
                            else_stmts[0]
                        );
                    }
                } else {
                    panic!("Expected else_body");
                }
            }
            _ => panic!("Expected Expr::If, got {:?}", expr),
        }
    }

    #[test]
    fn test_parse_if_no_else() {
        let mut parser = Parser::new("if x { 42 }");
        let expr = parser.parse_expr().unwrap();
        match expr.unpack() {
            Expr::If {
                condition,
                then_body,
                else_body,
            } => {
                assert_eq!(condition.unpack(), &Expr::Ident("x".to_string()));
                assert_eq!(then_body.len(), 1);
                assert!(else_body.is_none());
            }
            _ => panic!("Expected Expr::If, got {:?}", expr),
        }
    }

    #[test]
    fn test_parse_while() {
        let mut parser = Parser::new("while x < 10 { x = x + 1 }");
        let stmt = parser.parse_statement().unwrap();
        match stmt.unpack() {
            Stmt::While { condition, body } => {
                assert!(matches!(condition.unpack(), Expr::BinaryOp { .. }));
                assert!(!body.is_empty());
            }
            _ => panic!("Expected Stmt::While, got {:?}", stmt),
        }
    }

    #[test]
    fn test_parse_source_statement() {
        let mut parser = Parser::new(r#"source "config.fsh""#);
        let stmt = parser.parse_statement().unwrap();
        match stmt.unpack() {
            Stmt::Source { path, bash } => {
                assert!(!*bash);
                assert_eq!(
                    path.unpack(),
                    &Expr::String(vec![StringPart::Lit {
                        text: "config.fsh".to_string(),
                        quote: QuoteKind::Double,
                    }])
                );
            }
            _ => panic!("Expected Stmt::Source, got {:?}", stmt),
        }

        let mut parser2 = Parser::new(r#"source --bash "config.sh""#);
        let stmt2 = parser2.parse_statement().unwrap();
        match stmt2.unpack() {
            Stmt::Source { path, bash } => {
                assert!(*bash);
                assert_eq!(
                    path.unpack(),
                    &Expr::String(vec![StringPart::Lit {
                        text: "config.sh".to_string(),
                        quote: QuoteKind::Double,
                    }])
                );
            }
            _ => panic!("Expected Stmt::Source with bash flag, got {:?}", stmt2),
        }
    }

    #[allow(clippy::approx_constant)]
    #[test]
    fn test_parse_number_underscores() {
        let mut parser = Parser::new("1_000_000");
        let expr = parser.parse_expr().unwrap();
        assert_eq!(expr.unpack(), &Expr::Int(1000000));

        let mut parser = Parser::new("3.14_159");
        let expr = parser.parse_expr().unwrap();
        assert_eq!(expr.unpack(), &Expr::Float(3.14159));

        let mut parser = Parser::new("1_2_3_4");
        let expr = parser.parse_expr().unwrap();
        assert_eq!(expr.unpack(), &Expr::Int(1234));

        let mut parser = Parser::new("1_000_");
        assert!(parser.parse_expr().is_err());
    }

    #[test]
    fn test_var_slash_path_combined_into_single_arg() {
        // $HOME/.config/fshell/init.fsh should be parsed as a single
        // interpolated-string argument, not as two separate args.
        let mut p = Parser::new("cat $HOME/.config/fshell/init.fsh");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "cat");
                    assert_eq!(
                        args.len(),
                        1,
                        "should be 1 arg, got {}: {:?}",
                        args.len(),
                        args
                    );
                    match &args[0] {
                        Expr::String(parts) => {
                            assert_eq!(parts.len(), 2);
                            assert_eq!(
                                parts[0],
                                StringPart::Expr {
                                    expr: Box::new(Expr::Variable("HOME".to_string())),
                                    quote: QuoteKind::Unquoted,
                                }
                            );
                            assert_eq!(
                                parts[1],
                                StringPart::Lit {
                                    text: "/.config/fshell/init.fsh".to_string(),
                                    quote: QuoteKind::Unquoted,
                                }
                            );
                        }
                        other => panic!("Expected Expr::String, got {:?}", other),
                    }
                } else {
                    panic!("Expected PipelineStage::CommandCall");
                }
            } else {
                panic!("Expected Expr::Pipeline");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[allow(clippy::collapsible_if)]
    #[test]
    fn test_var_not_followed_by_slash_stays_variable() {
        // $HOME without a trailing / should remain Expr::Variable
        let mut p = Parser::new("echo $HOME");
        let stmts = p.parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] {
                    assert_eq!(args.len(), 1);
                    assert_eq!(args[0], Expr::Variable("HOME".to_string()));
                }
            }
        }
    }

    #[allow(clippy::collapsible_if)]
    #[test]
    fn test_var_dot_member_access_in_args() {
        // $process.spawn in command args should be parsed as a single
        // member-access expression, reflecting fshell's structured data model.
        let mut p = Parser::new("echo $process.spawn");
        let stmts = p.parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] {
                    assert_eq!(args.len(), 1);
                    assert_eq!(
                        args[0],
                        Expr::MemberAccess {
                            expr: Box::new(Expr::Variable("process".to_string())),
                            member: "spawn".to_string(),
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn test_ls_dash_l_dot_dot() {
        let mut p = Parser::new("ls -l ..");
        match p.parse_statements() {
            Ok(stmts) => {
                println!("Successfully parsed: {:?}", stmts);
                assert_eq!(stmts.len(), 1);
            }
            Err(e) => {
                panic!("Failed to parse: {:?}", e);
            }
        }
    }

    #[test]
    fn test_parse_chmod_plus_x_as_command() {
        // `chmod +x file.sh` must be a command call with a literal "+x" arg,
        // not the arithmetic expression `chmod + x`.
        let mut p = Parser::new("chmod +x start-tModLoader.sh");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1, "expected one statement, got: {:?}", stmts);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "chmod");
                    assert_eq!(args.len(), 2);
                    assert_eq!(
                        args[0],
                        Expr::String(vec![StringPart::unquoted("+x".to_string())])
                    );
                    assert_eq!(
                        args[1],
                        Expr::String(vec![StringPart::unquoted(
                            "start-tModLoader.sh".to_string()
                        )])
                    );
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Expr::Pipeline");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_chmod_symbolic_modes() {
        // Symbolic chmod modes like `a+x` and `u+x,g+w` must stay single literal args.
        for input in ["chmod a+x file.sh", "chmod u+x,g+w file.sh"] {
            let mut p = Parser::new(input);
            let stmts = p.parse_statements().unwrap();
            if let Stmt::Expr(expr) = stmts[0].unpack() {
                if let Expr::Pipeline(pipeline) = expr.unpack() {
                    if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                        assert_eq!(name, "chmod");
                        assert_eq!(args.len(), 2);
                        assert!(matches!(&args[0], Expr::String(parts) if parts.len() == 1));
                    }
                }
            }
        }
    }

    #[test]
    fn test_parse_operator_like_command_args_as_literals() {
        // Operators are ordinary command arguments. Expressions in command
        // arguments must use explicit syntax such as `$((1 + 2))`.
        let mut p = Parser::new("echo 1 + 2");
        let stmts = p.parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "echo");
                    assert_eq!(args.len(), 3);
                    assert_eq!(
                        args[1],
                        Expr::String(vec![StringPart::unquoted("+".to_string())])
                    );
                }
            }
        }

        // Bare arithmetic still parses as an expression, not a command.
        let mut p2 = Parser::new("a + 1");
        let stmts2 = p2.parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts2[0].unpack() {
            assert!(matches!(
                expr.unpack(),
                Expr::BinaryOp { op: BinOp::Add, .. }
            ));
        }
    }

    #[test]
    fn test_parse_dash_option_value_as_literal_argument() {
        // A conventional `-` option value must not be parsed as subtraction
        // from the preceding long option.
        let mut p = Parser::new("codesign --force --sign - ~/dev/app.dylib");
        let stmts = p.parse_statements().unwrap();
        let Stmt::Expr(expr) = stmts[0].unpack() else {
            panic!("Expected Stmt::Expr");
        };
        let Expr::Pipeline(pipeline) = expr.unpack() else {
            panic!("Expected Expr::Pipeline");
        };
        let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] else {
            panic!("Expected CommandCall stage");
        };
        assert_eq!(name, "codesign");
        assert_eq!(args.len(), 4);
        assert!(
            args.iter()
                .all(|arg| matches!(arg.unpack(), Expr::String(_)))
        );
        assert_eq!(
            args[2].unpack(),
            &Expr::String(vec![StringPart::unquoted("-")])
        );
    }

    #[test]
    fn test_trailing_operator_is_a_command_argument() {
        // A word followed by an operator is only an expression when an operand
        // follows it. At the end of a line the token is a command argument, and
        // the trailing newline must not change that.
        for (src, argument) in [
            ("echo *\n", "*"),
            ("echo +\n", "+"),
            ("echo and\n", "and"),
            ("echo * ; echo ok\n", "*"),
        ] {
            let stage = last_stage_of(src);
            let PipelineStage::CommandCall { name, args, .. } = &stage else {
                panic!("{src:?}: expected a command call, got {stage:?}");
            };
            assert_eq!(name, "echo", "{src:?}");
            assert_eq!(
                args.iter()
                    .map(|arg| match arg.unpack() {
                        Expr::String(parts) => StringPart::literal_text(parts).unwrap_or_default(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>(),
                vec![argument.to_string()],
                "{src:?}"
            );
        }
    }

    #[test]
    fn test_standalone_dash_is_command_argument() {
        // A lone `-` after a command word is a command argument (a flag or the
        // POSIX stdin/stdout marker), never the subtraction operator. Regression
        // for `python3 - <<'PY'` / `cat - file` being parsed as `python3 - <body>`.
        for (src, expected_name, expected_args) in [
            ("echo - x", "echo", vec!["-", "x"]),
            ("git diff -", "git", vec!["diff", "-"]),
            ("cmd - file", "cmd", vec!["-", "file"]),
            ("echo -x", "echo", vec!["-x"]),
        ] {
            let mut p = Parser::new(src);
            let stmts = p.parse_statements().unwrap();
            let Stmt::Expr(expr) = stmts[0].unpack() else {
                panic!("expected Stmt::Expr for {src}");
            };
            let Expr::Pipeline(pipeline) = expr.unpack() else {
                panic!("expected Expr::Pipeline for {src}");
            };
            let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] else {
                panic!("expected CommandCall stage for {src}");
            };
            assert_eq!(name, expected_name, "command name for {src}");
            let got: Vec<&str> = args
                .iter()
                .map(|arg| match arg.unpack() {
                    Expr::String(parts) => match parts.as_slice() {
                        [StringPart::Lit { text: s, .. }] => s.as_str(),
                        other => panic!("unexpected arg parts for {src}: {other:?}"),
                    },
                    other => panic!("unexpected arg for {src}: {other:?}"),
                })
                .collect();
            assert_eq!(got, expected_args, "args for {src}");
        }
    }

    #[test]
    fn test_posix_control_flow_points_at_sh_blocks() {
        for (src, keyword) in [
            ("if true; then echo hi; fi", "if"),
            ("for i in 1 2; do echo $i; done", "for"),
            ("while true; do echo hi; done", "while"),
        ] {
            let err = Parser::new(src).parse_statements().unwrap_err();
            let message = err.to_string();
            assert!(message.contains(keyword), "{src:?}: {message}");
            assert!(message.contains("sh { ... }"), "{src:?}: {message}");
        }
        // The native shape still parses.
        assert!(
            Parser::new("if true { echo hi }")
                .parse_statements()
                .is_ok()
        );
        assert!(
            Parser::new("for i in [1, 2] { echo $i }")
                .parse_statements()
                .is_ok()
        );
        assert!(
            Parser::new("while true { break }")
                .parse_statements()
                .is_ok()
        );
    }

    #[test]
    fn test_standalone_dash_heredoc_is_command_redirect() {
        // `cmd - <<EOF` is command `cmd` with a `-` argument and a heredoc stdin
        // redirect, not a subtraction with the heredoc body as right operand.
        let mut p = Parser::new("python3 - <<'PY'\nprint(1)\nPY\n");
        let stmts = p.parse_statements().unwrap();
        let Stmt::Expr(expr) = stmts[0].unpack() else {
            panic!("expected Stmt::Expr");
        };
        let Expr::Pipeline(pipeline) = expr.unpack() else {
            panic!("expected Expr::Pipeline");
        };
        let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] else {
            panic!("expected CommandCall stage");
        };
        assert_eq!(name, "python3");
        assert_eq!(args.len(), 1);
        assert_eq!(
            args[0].unpack(),
            &Expr::String(vec![StringPart::unquoted("-")])
        );
        assert!(
            pipeline
                .stages
                .iter()
                .any(|stage| matches!(stage, PipelineStage::Heredoc { .. })),
            "expected a Heredoc stage"
        );
    }

    #[test]
    fn test_parse_absolute_path_command() {
        let mut p = Parser::new("/bin/ls");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "/bin/ls");
                    assert!(args.is_empty());
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression for /bin/ls");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_absolute_path_command_with_args() {
        let mut p = Parser::new("/bin/echo \"hello\"");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "/bin/echo");
                    assert_eq!(args.len(), 1);
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression for /bin/echo");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_relative_path_command() {
        let mut p = Parser::new("./bin/ls");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "./bin/ls");
                    assert!(args.is_empty());
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression for ./bin/ls");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_parent_path_command() {
        let mut p = Parser::new("../bin/ls");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "../bin/ls");
                    assert!(args.is_empty());
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression for ../bin/ls");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_home_path_command_with_args() {
        let mut p = Parser::new("~/bin/tool --help");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "~/bin/tool");
                    assert_eq!(args.len(), 1);
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression for ~/bin/tool");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_plain_expression_unchanged() {
        let mut p = Parser::new("42");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            assert!(!matches!(expr.unpack(), Expr::Pipeline(_)));
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_inline_env_var() {
        let mut p = Parser::new("FOO=bar echo test");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall {
                    name, args, env, ..
                } = &pipeline.stages[0]
                {
                    assert_eq!(name, "echo");
                    assert_eq!(args.len(), 1);
                    assert_eq!(env.len(), 1);
                    assert_eq!(env[0].0, "FOO");
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_inline_env_var_with_path_command() {
        let mut p = Parser::new("BAR=baz /tmp/test.sh");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall {
                    name, args, env, ..
                } = &pipeline.stages[0]
                {
                    assert_eq!(name, "/tmp/test.sh");
                    assert!(args.is_empty());
                    assert_eq!(env.len(), 1);
                    assert_eq!(env[0].0, "BAR");
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_multiple_inline_env_vars() {
        let mut p = Parser::new("A=1 B=2 C=3 echo test");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall {
                    name, args, env, ..
                } = &pipeline.stages[0]
                {
                    assert_eq!(name, "echo");
                    assert_eq!(args.len(), 1);
                    assert_eq!(env.len(), 3);
                    assert_eq!(env[0].0, "A");
                    assert_eq!(env[1].0, "B");
                    assert_eq!(env[2].0, "C");
                } else {
                    panic!("Expected CommandCall stage");
                }
            } else {
                panic!("Expected Pipeline expression");
            }
        } else {
            panic!("Expected Stmt::Expr");
        }
    }

    #[test]
    fn test_parse_regular_assignment_still_works() {
        let mut p = Parser::new("FOO = bar");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Assign { name, .. } = stmts[0].unpack() {
            assert_eq!(name, "FOO");
        } else {
            panic!("Expected Stmt::Assign");
        }
    }

    #[test]
    fn test_parse_inline_pipeline() {
        let mut p = Parser::new("let x = $| ls |");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { expr, .. } = stmts[0].unpack() {
            assert!(matches!(expr.unpack(), Expr::InlinePipeline(_)));
        } else {
            panic!("expected Let statement with InlinePipeline");
        }
    }

    #[test]
    fn test_parse_inline_pipeline_multi_stage() {
        let mut p = Parser::new("let x = $| ls | count |");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { expr, .. } = stmts[0].unpack() {
            assert!(matches!(expr.unpack(), Expr::InlinePipeline(_)));
        } else {
            panic!("expected Let with InlinePipeline");
        }
    }

    #[test]
    fn test_parse_backtick_substitution() {
        let mut p = Parser::new("let x = `ls | count`");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { expr, .. } = stmts[0].unpack() {
            assert!(matches!(expr.unpack(), Expr::Substitution(_)));
        } else {
            panic!("expected Let with Substitution from backtick");
        }
    }

    #[test]
    fn test_parse_backtick_simple_cmd() {
        let mut p = Parser::new("echo `ls`");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
    }

    #[test]
    fn test_parse_cmd_substitution() {
        let mut p = Parser::new(r#"echo "found $(ls) files""#);
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);

        let mut p = Parser::new("let x = $(ls | count)");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { expr, .. } = stmts[0].unpack() {
            assert!(matches!(expr.unpack(), Expr::Substitution(_)));
        } else {
            panic!("expected Let with Substitution");
        }
    }

    #[test]
    fn test_parse_on_block() {
        let mut p = Parser::new("on exit { echo cleanup }");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        assert!(
            matches!(stmts[0].unpack(), Stmt::On { signal, handler: OnHandler::Block(_) } if signal == "exit")
        );
    }

    #[test]
    fn test_parse_on_fun() {
        let mut p = Parser::new("on sigint handler_fn");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        assert!(
            matches!(stmts[0].unpack(), Stmt::On { signal, handler: OnHandler::FunctionName(_) } if signal == "sigint")
        );
    }

    #[test]
    fn test_parse_exit() {
        let mut p = Parser::new("exit");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        assert!(matches!(stmts[0].unpack(), Stmt::Exit(None)));

        let mut p = Parser::new("exit 1");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Exit(Some(expr)) = stmts[0].unpack() {
            assert!(matches!(expr.unpack(), Expr::Int(1)));
        } else {
            panic!("expected Exit(Some(Int(1))), got {:#?}", stmts[0].unpack());
        }

        let mut p = Parser::new("exit $code + 1");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        assert!(matches!(stmts[0].unpack(), Stmt::Exit(Some(_))));
    }

    #[test]
    fn test_triple_quoted_string() {
        let stmts = Parser::new(
            r#"
        let x = """
            hello
            world
            """
        "#,
        )
        .parse_statements()
        .unwrap();
        assert_eq!(stmts.len(), 1);
        assert!(matches!(stmts[0].unpack(), Stmt::Let { .. }));
    }

    #[test]
    fn test_dedent_basic() {
        let input = "    hello\n    world";
        let result = dedent(input);
        assert_eq!(result, "hello\nworld");
    }

    #[test]
    fn test_dedent_no_dedent() {
        let input = "hello\nworld";
        let result = dedent(input);
        assert_eq!(result, "hello\nworld");
    }

    #[test]
    fn test_dedent_empty_lines() {
        let input = "    hello\n\n    world";
        let result = dedent(input);
        assert_eq!(result, "hello\n\nworld");
    }

    #[test]
    fn test_strip_leading_tabs_keeps_line_endings() {
        let input = "\t\thello\n\t  world\n";
        let result = strip_leading_tabs(input);
        assert_eq!(result, "hello\n  world\n");
    }

    #[test]
    fn test_strip_leading_tabs_only_at_line_start() {
        let input = "  \tindented\n\ttabbed\n";
        let result = strip_leading_tabs(input);
        assert_eq!(result, "  \tindented\ntabbed\n");
    }

    #[test]
    fn test_scan_heredoc_delimiter_words() {
        let spec = scan_heredoc_delimiter("<<EOF\n").expect("header");
        assert_eq!(spec.delimiter, "EOF");
        assert!(!spec.strip_tabs);
        assert_eq!(spec.consumed, 5);

        let spec = scan_heredoc_delimiter("<<-EOF\n").expect("dash header");
        assert_eq!(spec.delimiter, "EOF");
        assert!(spec.strip_tabs);
        assert_eq!(spec.consumed, 6);

        for src in ["<<'E O F'\n", "<<\"E O F\"\n"] {
            let spec = scan_heredoc_delimiter(src).expect("quoted delimiter");
            assert_eq!(spec.delimiter, "E O F", "{src:?}");
        }
        for (src, delimiter) in [
            ("<<E\\OF\n", "EOF"),
            ("<<E\"O\"F\n", "EOF"),
            ("<<'E'OF\n", "EOF"),
        ] {
            let spec = scan_heredoc_delimiter(src).expect("mixed delimiter");
            assert_eq!(spec.delimiter, delimiter, "{src:?}");
        }
        let spec = scan_heredoc_delimiter("<<$X rest").expect("literal delimiter");
        assert_eq!(spec.delimiter, "$X");
    }

    #[test]
    fn test_scan_heredoc_delimiter_rejects_non_headers() {
        assert!(scan_heredoc_delimiter("<<<word").is_none());
        assert!(scan_heredoc_delimiter("<<(cmd)").is_none());
        assert!(scan_heredoc_delimiter("<<").is_none());
        assert!(scan_heredoc_delimiter("<<-").is_none());
        assert!(scan_heredoc_delimiter("<<\n").is_none());
        assert!(scan_heredoc_delimiter("cat <<EOF").is_none());
    }

    #[test]
    fn test_scan_heredoc_delimiter_counts_bytes() {
        let spec = scan_heredoc_delimiter("<<δ rest").expect("unicode delimiter");
        assert_eq!(spec.delimiter, "δ");
        // `<<` (2) + `δ` (2) + the trailing blank.
        assert_eq!(spec.consumed, 5);

        let spec = scan_heredoc_delimiter("<<EOF   rest").expect("trailing blanks");
        assert_eq!(spec.consumed, 8);
    }

    #[test]
    fn test_dedent_mixed_width_whitespace_does_not_split_characters() {
        // U+3000 is three bytes but one character. A byte-based indent would
        // slice at byte 1 and panic; the indent is a character count.
        let input = "\u{3000}hello\n world";
        let result = dedent(input);
        assert_eq!(result, "hello\nworld");
    }

    #[test]
    fn test_dedent_unicode_content_after_ascii_indent() {
        let input = "    héllo\n    wörld";
        let result = dedent(input);
        assert_eq!(result, "héllo\nwörld");
    }

    #[test]
    fn test_dedent_keeps_short_whitespace_only_lines() {
        let input = "    hello\n \n    world";
        let result = dedent(input);
        assert_eq!(result, "hello\n \nworld");
    }

    #[test]
    fn test_parse_string_parts_no_interp() {
        let parts = parse_string_parts("hello world", Span::detached()).unwrap();
        assert_eq!(parts.len(), 1);
        assert!(matches!(&parts[0], StringPart::Lit { text: s, .. } if s == "hello world"));
    }

    #[test]
    fn test_parse_string_parts_var_interp() {
        let parts = parse_string_parts("hello $name", Span::detached()).unwrap();
        assert_eq!(parts.len(), 2);
        assert!(matches!(&parts[0], StringPart::Lit { text: s, .. } if s == "hello "));
        assert!(matches!(&parts[1], StringPart::Expr { .. }));
    }

    #[test]
    fn test_parse_string_parts_dollar_interp() {
        // `${...}` uses the parameter-expansion grammar, exactly like a
        // double-quoted string.
        let parts = parse_string_parts("count: ${name}", Span::detached()).unwrap();
        assert_eq!(parts.len(), 2);
        assert!(matches!(&parts[0], StringPart::Lit { text: s, .. } if s == "count: "));
        assert!(matches!(&parts[1], StringPart::Expr { .. }));

        // Modifiers like `${path:t}` must expand, not be parsed as a generic
        // expression (which used to fail on the `:t`).
        let modifier = parse_string_parts("${path:t}", Span::detached()).unwrap();
        assert_eq!(modifier.len(), 1);
        assert!(matches!(
            &modifier[0],
            StringPart::Expr { expr: e, .. }
                if matches!(
                    e.unpack(),
                    Expr::VarWithModifier {
                        modifier: ParamModifier::Tail,
                        ..
                    }
                )
        ));

        // Special parameters and command substitution also work in text bodies.
        let special = parse_string_parts("argv: $@", Span::detached()).unwrap();
        assert_eq!(special.len(), 2);
        assert!(matches!(
            &special[1],
            StringPart::Expr { expr: e, .. } if matches!(e.unpack(), Expr::Variable(name) if name == "@")
        ));

        // Bare braces stay literal text (nginx/JSON bodies).
        let literal_brace = parse_string_parts("server { listen 80; }", Span::detached()).unwrap();
        assert_eq!(literal_brace.len(), 1);
        assert!(
            matches!(&literal_brace[0], StringPart::Lit { text: s, .. } if s == "server { listen 80; }")
        );
    }

    #[test]
    fn test_double_quoted_command_and_arithmetic_expansions() {
        let stmts = Parser::new(r#"echo "before $(echo hi) $((1 + 2)) after""#)
            .parse_statements()
            .unwrap();
        let Stmt::Expr(expr) = stmts[0].unpack() else {
            panic!("expected expression statement");
        };
        let Expr::Pipeline(pipeline) = expr.unpack() else {
            panic!("expected pipeline");
        };
        let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] else {
            panic!("expected command call");
        };
        let Expr::String(parts) = args[0].unpack() else {
            panic!("expected interpolated string");
        };
        assert!(matches!(&parts[0], StringPart::Lit { text: value, .. } if value == "before "));
        assert!(matches!(
            &parts[1],
            StringPart::Expr { expr, .. } if matches!(expr.unpack(), Expr::Substitution(_))
        ));
        assert!(matches!(&parts[2], StringPart::Lit { text: value, .. } if value == " "));
        assert!(matches!(
            &parts[3],
            StringPart::Expr { expr, .. } if matches!(expr.unpack(), Expr::ArithmeticExpansion(_))
        ));
        assert!(matches!(&parts[4], StringPart::Lit { text: value, .. } if value == " after"));
    }

    #[test]
    fn test_heredoc_basic() {
        let stmts = Parser::new("let x = <<EOF\nhello world\nEOF\n")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { name, expr, .. } = stmts[0].unpack() {
            assert_eq!(name, "x");
            assert!(matches!(expr.unpack(), Expr::MultiLineString { .. }));
        } else {
            panic!("Expected Stmt::Let");
        }
    }

    #[test]
    fn test_heredoc_no_interpolation() {
        let stmts = Parser::new("let x = <<'EOF'\nhello $world\nEOF\n")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { expr, .. } = stmts[0].unpack() {
            assert!(matches!(expr.unpack(), Expr::RawMultiLineString(_)));
        } else {
            panic!("Expected Stmt::Let");
        }
    }

    #[test]
    fn test_heredoc_as_command_arg() {
        let stmts = Parser::new("cat <<EOF\nhello\nEOF\n")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
    }

    #[test]
    fn test_heredoc_tab_strip() {
        let stmts = Parser::new("cat <<-EOF\n\thello\n\tEOF\n")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        assert_eq!(heredoc_body(&stmts[0]).as_deref(), Some("hello\n"));
    }

    #[test]
    fn test_heredoc_tab_strip_ignores_delimiter_quoting() {
        for src in [
            "cat <<-EOF\n\t\thello\n\t  world\n\tEOF\n",
            "cat <<-'EOF'\n\t\thello\n\t  world\n\tEOF\n",
            "cat <<-\"EOF\"\n\t\thello\n\t  world\n\tEOF\n",
        ] {
            let stmts = Parser::new(src).parse_statements().unwrap();
            assert_eq!(
                heredoc_body(&stmts[0]).as_deref(),
                Some("hello\n  world\n"),
                "{src:?}"
            );
        }
    }

    /// Text of a `let` bound to a multi-line string.
    fn let_multiline_text(stmt: &Stmt) -> String {
        let Stmt::Let { expr, .. } = stmt.unpack() else {
            panic!("expected a let statement, got {stmt:?}");
        };
        let Expr::MultiLineString { parts } = expr.unpack() else {
            panic!("expected a multi-line string, got {expr:?}");
        };
        parts
            .iter()
            .map(|part| match part {
                StringPart::Lit { text, .. } => text.clone(),
                StringPart::Expr { .. } => "<expr>".to_string(),
            })
            .collect()
    }

    #[test]
    fn test_value_heredoc_keeps_the_trailing_newline() {
        let stmts = Parser::new("let x = <<EOF\nbody\nEOF\n")
            .parse_statements()
            .unwrap();
        assert_eq!(let_multiline_text(&stmts[0]), "body\n");
    }

    #[test]
    fn test_value_heredoc_allows_a_trailing_comment() {
        let stmts = Parser::new("let x = <<EOF # note\nbody\nEOF\n")
            .parse_statements()
            .unwrap();
        assert_eq!(let_multiline_text(&stmts[0]), "body\n");
    }

    #[test]
    fn test_value_heredoc_header_must_end_its_line() {
        let err = Parser::new("let x = <<EOF ; echo hi\nbody\nEOF\n")
            .parse_statements()
            .unwrap_err();
        assert!(
            matches!(&err, ParseError::SyntaxError { message, .. } if message.contains("must end its line")),
            "unexpected error: {err:?}"
        );
    }

    /// Body captured for `sh { ... }`.
    fn posix_block_body(src: &str) -> String {
        let stmts = Parser::new(src).parse_statements().unwrap();
        match stmts[0].unpack() {
            Stmt::PosixBlock { body } => body.clone(),
            other => panic!("expected a POSIX block, got {other:?}"),
        }
    }

    #[test]
    fn test_posix_block_heredoc_body_inside_the_block() {
        let src = "sh {\ncat <<EOF\nbody with } brace\nEOF\n}\n";
        let body = posix_block_body(src);
        assert!(body.contains("body with } brace"), "{body:?}");
    }

    #[test]
    fn test_posix_block_heredoc_body_after_the_closing_brace() {
        let body = posix_block_body("sh { cat <<EOF }\nhello\nEOF\n");
        assert!(body.contains("cat <<EOF"), "{body:?}");
        assert!(body.contains("\nhello\nEOF\n"), "{body:?}");
    }

    #[test]
    fn test_posix_block_heredocs_after_the_closing_brace_keep_header_order() {
        let body = posix_block_body("sh { cat <<A; cat <<B }\none\nA\ntwo\nB\n");
        let one = body.find("one\nA\n").expect("first body");
        let two = body.find("two\nB\n").expect("second body");
        assert!(one < two, "{body:?}");
    }

    #[test]
    fn test_posix_block_hash_in_a_word_is_not_a_comment() {
        let body = posix_block_body("sh { echo foo#bar }\n");
        assert!(body.contains("foo#bar"), "{body:?}");
    }

    #[test]
    fn test_posix_block_comment_ignores_heredoc_headers_and_braces() {
        let body = posix_block_body("sh { # <<EOF }\necho hi }\n");
        assert!(body.contains("# <<EOF }"), "{body:?}");
    }

    #[test]
    fn test_posix_block_arithmetic_shift_is_not_a_heredoc() {
        let body = posix_block_body("sh { echo $((1 << 2)) }\n");
        assert!(body.contains("$((1 << 2))"), "{body:?}");
    }

    #[test]
    fn test_posix_block_parameter_expansion_brace_is_not_the_closer() {
        let body = posix_block_body("sh { echo ${var:-x} }\n");
        assert!(body.contains("${var:-x}"), "{body:?}");
    }

    #[test]
    fn test_posix_block_quoted_brace_is_literal() {
        let body = posix_block_body("sh { echo '}' }\n");
        assert!(body.contains("'}'"), "{body:?}");
    }

    #[test]
    fn test_posix_block_heredoc_must_end_the_block_line() {
        let err = Parser::new("sh { cat <<EOF }; echo hi\nbody\nEOF\n")
            .parse_statements()
            .unwrap_err();
        assert!(
            matches!(&err, ParseError::SyntaxError { message, .. } if message.contains("must end the block's line")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn test_heredoc_body_preserves_indentation_and_trailing_newline() {
        let src = "cat <<EOF\n    hello\n      world\nEOF\n";
        let stmts = Parser::new(src).parse_statements().unwrap();
        assert_eq!(
            heredoc_body(&stmts[0]).as_deref(),
            Some("    hello\n      world\n")
        );
    }

    #[test]
    fn test_heredoc_quoting_controls_expansion_not_indentation() {
        let plain = Parser::new("cat <<EOF\n    hello\nEOF\n")
            .parse_statements()
            .unwrap();
        let quoted = Parser::new("cat <<'EOF'\n    hello\nEOF\n")
            .parse_statements()
            .unwrap();
        assert_eq!(
            heredoc_body(&plain[0]).as_deref(),
            heredoc_body(&quoted[0]).as_deref()
        );
        assert_eq!(heredoc_body(&plain[0]).as_deref(), Some("    hello\n"));
    }

    /// The pipeline of a statement parsed as a bare command.
    fn pipeline_of(stmt: &Stmt) -> Option<&Pipeline> {
        match stmt {
            Stmt::Spanned { stmt, .. } => pipeline_of(stmt),
            Stmt::Expr(Expr::Pipeline(pipeline)) => Some(pipeline),
            Stmt::Expr(Expr::Spanned { expr, .. }) => match expr.unpack() {
                Expr::Pipeline(pipeline) => Some(pipeline),
                _ => None,
            },
            _ => None,
        }
    }

    fn heredoc_body(stmt: &Stmt) -> Option<String> {
        let stage = pipeline_of(stmt)?
            .stages
            .iter()
            .find(|stage| matches!(stage, PipelineStage::Heredoc { .. }))?;
        let PipelineStage::Heredoc { content, .. } = stage else {
            return None;
        };
        match content {
            Expr::RawMultiLineString(text) => Some(text.clone()),
            Expr::MultiLineString { parts, .. } => Some(
                parts
                    .iter()
                    .map(|part| match part {
                        StringPart::Lit { text, .. } => text.clone(),
                        StringPart::Expr { .. } => "<expr>".to_string(),
                    })
                    .collect(),
            ),
            other => panic!("unexpected here-document body: {other:?}"),
        }
    }

    #[test]
    fn test_heredocs_on_one_line_read_bodies_in_order() {
        // Every body starts after the newline that ends the command line, in
        // header order — `cat <<A; cat <<B` is two commands, each with its own
        // body, not one command whose body is the rest of the line.
        let stmts = Parser::new("cat <<A; cat <<B\none\nA\ntwo\nB\n")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 2);
        assert_eq!(heredoc_body(&stmts[0]).as_deref(), Some("one\n"));
        assert_eq!(heredoc_body(&stmts[1]).as_deref(), Some("two\n"));
    }

    #[test]
    fn test_heredoc_bodies_pair_across_and_chain() {
        let stmts = Parser::new("cat <<A && cat <<B\none\nA\ntwo\nB\n")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        let Stmt::And(lhs, rhs) = stmts[0].unpack() else {
            panic!("expected an and-chain, got {:?}", stmts[0]);
        };
        assert_eq!(heredoc_body(lhs).as_deref(), Some("one\n"));
        assert_eq!(heredoc_body(rhs).as_deref(), Some("two\n"));
    }

    #[test]
    fn test_heredoc_body_may_start_with_a_blank_line() {
        let stmts = Parser::new("cat <<A\n\nx\nA\n").parse_statements().unwrap();
        assert_eq!(heredoc_body(&stmts[0]).as_deref(), Some("\nx\n"));
    }

    #[test]
    fn test_heredoc_inside_block_reads_body_after_the_line() {
        let stmts = Parser::new("if true { cat <<EOF }\nhello\nEOF\n")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        let Stmt::Spanned { stmt, .. } = &stmts[0] else {
            panic!("expected a spanned statement");
        };
        let Stmt::Expr(Expr::Spanned { expr, .. }) = stmt.unpack() else {
            panic!("expected an if expression, got {stmt:?}");
        };
        let Expr::If { then_body, .. } = expr.unpack() else {
            panic!("expected an if expression, got {expr:?}");
        };
        assert_eq!(heredoc_body(&then_body[0]).as_deref(), Some("hello\n"));
    }

    #[test]
    fn test_unterminated_heredoc_is_an_error() {
        assert!(Parser::new("cat <<EOF\nbody\n").parse_statements().is_err());
    }

    #[test]
    fn test_heredoc_delimiter_is_one_word_after_quote_removal() {
        for (src, delimiter) in [
            ("cat <<E.O.F\nbody\nE.O.F\n", "E.O.F"),
            ("cat <<E\"O\"F\nbody\nEOF\n", "EOF"),
            ("cat <<E\\OF\nbody\nEOF\n", "EOF"),
            ("cat <<'EOF'\nbody\nEOF\n", "EOF"),
        ] {
            let stmts = Parser::new(src).parse_statements().unwrap();
            let stage = pipeline_of(&stmts[0])
                .unwrap()
                .stages
                .iter()
                .find(|stage| matches!(stage, PipelineStage::Heredoc { .. }))
                .unwrap();
            let PipelineStage::Heredoc {
                delimiter: parsed,
                content,
                ..
            } = stage
            else {
                unreachable!("found above");
            };
            assert_eq!(parsed, delimiter, "{src:?}");
            assert!(
                !matches!(content, Expr::MultiLineString { .. } if src.contains("E\"O\"F")),
                "a quoted delimiter part must suppress interpolation in {src:?}"
            );
        }
    }

    #[test]
    fn test_heredoc_terminator_is_the_whole_line() {
        // `EOF` followed by blanks names a different line: the body continues.
        assert!(
            Parser::new("cat <<EOF\nbody\nEOF   \n")
                .parse_statements()
                .is_err()
        );
        assert_eq!(
            heredoc_body(
                &Parser::new("cat <<EOF\nbody\nEOF\n")
                    .parse_statements()
                    .unwrap()[0]
            )
            .as_deref(),
            Some("body\n")
        );
    }

    #[test]
    fn test_background_single_ampersand() {
        let stmts = Parser::new("sleep 1 &").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        assert!(matches!(stmts[0].unpack(), Stmt::Background(_)));
    }

    #[test]
    fn test_background_let() {
        let stmts = Parser::new("let x = 42 &").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        assert!(matches!(stmts[0].unpack(), Stmt::Background(_)));
    }

    #[test]
    fn test_background_not_confused_with_and() {
        let stmts = Parser::new("true && false").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        // Should be Stmt::And, not background
    }

    #[test]
    fn test_background_then_another_stmt() {
        let stmts = Parser::new("sleep 1 & echo done")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 2);
        assert!(matches!(stmts[0].unpack(), Stmt::Background(_)));
    }

    #[test]
    fn test_ansi_c_quote_newline() {
        let stmts = Parser::new(r#"let x = $'hello\nworld'"#)
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { expr, .. } = stmts[0].unpack() {
            if let Expr::AnsiCQuote(s) = expr.unpack() {
                assert_eq!(s, "hello\nworld");
            } else {
                panic!("Expected AnsiCQuote");
            }
        } else {
            panic!("Expected Stmt::Let");
        }
    }

    #[test]
    fn test_ansi_c_quote_tab() {
        let stmts = Parser::new(r#"$'col1\tcol2'"#).parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::AnsiCQuote(s) = expr.unpack() {
                assert_eq!(s, "col1\tcol2");
            } else {
                panic!("Expected AnsiCQuote");
            }
        }
    }

    #[test]
    fn test_ansi_c_quote_literal_backslash() {
        let stmts = Parser::new(r#"$'path\\to\\file'"#)
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::AnsiCQuote(s) = expr.unpack() {
                assert_eq!(s, r"path\to\file");
            }
        }
    }

    #[test]
    fn test_brace_expansion_simple() {
        let stmts = Parser::new("echo {a,b,c}").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                assert_eq!(p.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &p.stages[0] {
                    assert_eq!(name, "echo");
                    assert_eq!(args.len(), 3);
                    assert_eq!(
                        args[0],
                        Expr::String(vec![StringPart::unquoted("a".to_string())])
                    );
                    assert_eq!(
                        args[1],
                        Expr::String(vec![StringPart::unquoted("b".to_string())])
                    );
                    assert_eq!(
                        args[2],
                        Expr::String(vec![StringPart::unquoted("c".to_string())])
                    );
                } else {
                    panic!("Expected CommandCall");
                }
            } else {
                panic!("Expected Pipeline");
            }
        } else {
            panic!("Expected Expr");
        }
    }

    #[test]
    fn test_brace_expansion_with_prefix() {
        let stmts = Parser::new("echo file.{txt,bak}")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                if let PipelineStage::CommandCall { name, args, .. } = &p.stages[0] {
                    assert_eq!(name, "echo");
                    assert_eq!(args.len(), 2);
                    assert_eq!(
                        args[0],
                        Expr::String(vec![StringPart::unquoted("file.txt".to_string())])
                    );
                    assert_eq!(
                        args[1],
                        Expr::String(vec![StringPart::unquoted("file.bak".to_string())])
                    );
                }
            }
        }
    }

    #[test]
    fn test_brace_expansion_range() {
        let stmts = Parser::new("echo {1..3}").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                if let PipelineStage::CommandCall { name, args, .. } = &p.stages[0] {
                    assert_eq!(name, "echo");
                    assert_eq!(args.len(), 3);
                    assert_eq!(
                        args[0],
                        Expr::String(vec![StringPart::unquoted("1".to_string())])
                    );
                    assert_eq!(
                        args[1],
                        Expr::String(vec![StringPart::unquoted("2".to_string())])
                    );
                    assert_eq!(
                        args[2],
                        Expr::String(vec![StringPart::unquoted("3".to_string())])
                    );
                }
            }
        }
    }

    #[test]
    fn test_brace_map_literal_still_works() {
        let stmts = Parser::new("echo {x: 1}").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                if let PipelineStage::CommandCall { name, args, .. } = &p.stages[0] {
                    assert_eq!(name, "echo");
                    assert_eq!(args.len(), 1);
                    assert!(matches!(args[0].unpack(), Expr::Map(_)));
                }
            }
        }
    }

    #[test]
    fn test_find_exec_placeholder_is_literal_command_argument() {
        let stmts = Parser::new("find . -maxdepth 0 -exec true {} +")
            .parse_statements()
            .unwrap();
        let Stmt::Expr(expr) = stmts[0].unpack() else {
            panic!("Expected command expression");
        };
        let Expr::Pipeline(pipeline) = expr.unpack() else {
            panic!("Expected pipeline expression");
        };
        let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] else {
            panic!("Expected external command call");
        };
        assert!(args.iter().any(|arg| {
            matches!(
                arg.unpack(),
                Expr::String(parts)
                    if parts == &vec![StringPart::unquoted("{}".to_string())]
            )
        }));
        assert!(args.iter().any(|arg| {
            matches!(
                arg.unpack(),
                Expr::String(parts)
                    if parts == &vec![StringPart::unquoted("+".to_string())]
            )
        }));
    }

    #[test]
    fn test_process_substitution() {
        let stmts = Parser::new("diff <(sort a) <(sort b)")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                if let PipelineStage::CommandCall { name, args, .. } = &p.stages[0] {
                    assert_eq!(name, "diff");
                    assert_eq!(args.len(), 2);
                    assert!(matches!(
                        args[0].unpack(),
                        Expr::ProcessSubst {
                            direction: ProcessSubstDirection::Input,
                            ..
                        }
                    ));
                    assert!(matches!(
                        args[1].unpack(),
                        Expr::ProcessSubst {
                            direction: ProcessSubstDirection::Input,
                            ..
                        }
                    ));
                }
            }
        }
    }

    #[test]
    fn test_param_expansion_tail() {
        let stmts = Parser::new(r#"let x = ${path:t}"#)
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { name, expr, .. } = stmts[0].unpack() {
            assert_eq!(name, "x");
            assert!(matches!(
                expr.unpack(),
                Expr::VarWithModifier {
                    name: _,
                    modifier: ParamModifier::Tail
                }
            ));
        }
    }

    #[test]
    fn test_param_expansion_head() {
        let stmts = Parser::new(r#"let x = ${path:h}"#)
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { name, expr, .. } = stmts[0].unpack() {
            assert_eq!(name, "x");
            match expr.unpack() {
                Expr::VarWithModifier {
                    name: _,
                    modifier: ParamModifier::Head,
                } => {}
                other => panic!("Expected VarWithModifier with Head, got {:?}", other),
            }
        }
    }

    #[test]
    fn test_param_expansion_root() {
        let stmts = Parser::new(r#"let x = ${path:r}"#)
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        match stmts[0].unpack() {
            Stmt::Let { expr, .. } => match expr.unpack() {
                Expr::VarWithModifier {
                    modifier: ParamModifier::Root,
                    ..
                } => {}
                other => panic!("Expected VarWithModifier Root, got {:?}", other),
            },
            other => panic!("Expected Let, got {:?}", other),
        }
    }

    #[test]
    fn test_param_expansion_ext() {
        let stmts = Parser::new(r#"let x = ${path:e}"#)
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        match stmts[0].unpack() {
            Stmt::Let { expr, .. } => match expr.unpack() {
                Expr::VarWithModifier {
                    modifier: ParamModifier::Ext,
                    ..
                } => {}
                other => panic!("Expected VarWithModifier Ext, got {:?}", other),
            },
            other => panic!("Expected Let, got {:?}", other),
        }
    }

    #[test]
    fn test_here_string() {
        let stmts = Parser::new(r#"grep "hello" <<< "hello world""#)
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
    }

    #[test]
    fn test_braced_variable_without_modifier() {
        let stmts = Parser::new(r#"echo ${var}"#).parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &p.stages[0] {
                    assert!(matches!(args[0].unpack(), Expr::Variable(_)));
                }
            }
        }
    }

    #[test]
    fn test_shebang_skipped() {
        let stmts = Parser::new("#!/usr/bin/env fsh\nlet x = 42")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
    }

    #[test]
    fn test_shebang_with_blank_line() {
        let stmts = Parser::new("#!/usr/bin/env fsh\n\nlet x = 42")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
    }

    #[test]
    fn test_posix_block_keyword_is_sh_only() {
        // `sh { ... }` is the single inline POSIX block keyword.
        assert!(Parser::new("sh { echo hi }").parse_statements().is_ok());
        for keyword in ["posix", "bash"] {
            let src = format!("{keyword} {{ echo hi }}");
            match Parser::new(&src).parse_statements() {
                Err(ParseError::SyntaxError { message, .. }) => assert!(
                    message.contains("sh { ... }"),
                    "expected a hint to use `sh {{ ... }}` for `{keyword}`, got: {message}"
                ),
                other => panic!("expected a syntax error for `{keyword}` block, got: {other:?}"),
            }
        }
    }

    #[test]
    fn test_exit_code_parsing() {
        // Test $? variable parsing
        let stmts = Parser::new("echo $?").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &p.stages[0] {
                    assert_eq!(args[0].unpack(), &Expr::Variable("?".to_string()));
                } else {
                    panic!("Expected CommandCall");
                }
            } else {
                panic!("Expected Pipeline");
            }
        } else {
            panic!("Expected Expr");
        }

        // Test ? in expression context
        let stmts2 = Parser::new("let val = ?").parse_statements().unwrap();
        assert_eq!(stmts2.len(), 1);
        if let Stmt::Let { expr, .. } = stmts2[0].unpack() {
            assert_eq!(expr.unpack(), &Expr::Ident("?".to_string()));
        } else {
            panic!("Expected Let");
        }

        // Test $? inside double quoted string interpolation
        let stmts3 = Parser::new("echo \"exit: $?\"").parse_statements().unwrap();
        assert_eq!(stmts3.len(), 1);
        if let Stmt::Expr(expr) = stmts3[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &p.stages[0] {
                    if let Expr::String(parts) = args[0].unpack() {
                        assert_eq!(parts.len(), 2);
                        assert_eq!(
                            parts[0],
                            StringPart::Lit {
                                text: "exit: ".to_string(),
                                quote: QuoteKind::Double,
                            }
                        );
                        if let StringPart::Expr {
                            expr: inner_expr, ..
                        } = &parts[1]
                        {
                            assert_eq!(inner_expr.unpack(), &Expr::Variable("?".to_string()));
                        } else {
                            panic!("Expected StringPart::Expr");
                        }
                    } else {
                        panic!("Expected String expr");
                    }
                }
            }
        }

        // Test {?} inside double quoted string interpolation
        let stmts4 = Parser::new("echo \"exit: {?}\"")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts4.len(), 1);
        if let Stmt::Expr(expr) = stmts4[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &p.stages[0] {
                    if let Expr::String(parts) = args[0].unpack() {
                        assert_eq!(parts.len(), 2);
                        assert_eq!(
                            parts[0],
                            StringPart::Lit {
                                text: "exit: ".to_string(),
                                quote: QuoteKind::Double,
                            }
                        );
                        if let StringPart::Expr {
                            expr: inner_expr, ..
                        } = &parts[1]
                        {
                            assert_eq!(inner_expr.unpack(), &Expr::Ident("?".to_string()));
                        } else {
                            panic!("Expected StringPart::Expr");
                        }
                    } else {
                        panic!("Expected String expr");
                    }
                }
            }
        }
    }

    #[test]
    fn parse_default_modifier() {
        let expr = Parser::new("${var:-fallback}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Default(_),
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!("Expected VarWithModifier with Default, got {:?}", expr),
        }
    }

    #[test]
    fn parse_assign_default_modifier() {
        let expr = Parser::new("${var:=value}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::AssignDefault(_),
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!(
                "Expected VarWithModifier with AssignDefault, got {:?}",
                expr
            ),
        }
    }

    #[test]
    fn parse_error_if_unset_modifier() {
        let expr = Parser::new("${var:?not set}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::ErrorIfUnset(_),
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!("Expected VarWithModifier with ErrorIfUnset, got {:?}", expr),
        }
    }

    #[test]
    fn parse_alternate_modifier() {
        let expr = Parser::new("${var:+has value}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Alternate(_),
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!("Expected VarWithModifier with Alternate, got {:?}", expr),
        }
    }

    #[test]
    fn parse_substring_modifier() {
        let expr = Parser::new("${var:2:5}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Substring { offset, length },
            } => {
                assert_eq!(name, "var");
                assert_eq!(*offset, 2i64);
                assert_eq!(*length, Some(5u64));
            }
            _ => panic!("Expected VarWithModifier with Substring, got {:?}", expr),
        }
    }

    #[test]
    fn parse_substring_offset_only() {
        let expr = Parser::new("${var:2}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Substring { offset, length },
            } => {
                assert_eq!(name, "var");
                assert_eq!(*offset, 2i64);
                assert_eq!(*length, None);
            }
            _ => panic!("Expected VarWithModifier with Substring, got {:?}", expr),
        }
    }

    #[test]
    fn parse_shortest_prefix() {
        let expr = Parser::new("${var#*/}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::ShortestPrefix(_),
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!(
                "Expected VarWithModifier with ShortestPrefix, got {:?}",
                expr
            ),
        }
    }

    #[test]
    fn parse_longest_prefix() {
        let expr = Parser::new("${var##*/}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::LongestPrefix(_),
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!(
                "Expected VarWithModifier with LongestPrefix, got {:?}",
                expr
            ),
        }
    }

    #[test]
    fn parse_shortest_suffix() {
        let expr = Parser::new("${var%.*}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::ShortestSuffix(_),
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!(
                "Expected VarWithModifier with ShortestSuffix, got {:?}",
                expr
            ),
        }
    }

    #[test]
    fn parse_longest_suffix() {
        let expr = Parser::new("${var%%.*}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::LongestSuffix(_),
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!(
                "Expected VarWithModifier with LongestSuffix, got {:?}",
                expr
            ),
        }
    }

    #[test]
    fn parse_replace_first() {
        let expr = Parser::new("${var/a/b}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Replace { global, .. },
            } => {
                assert_eq!(name, "var");
                assert!(!global);
            }
            _ => panic!("Expected VarWithModifier with Replace, got {:?}", expr),
        }
    }

    #[test]
    fn parse_replace_all() {
        let expr = Parser::new("${var//a/b}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Replace { global, .. },
            } => {
                assert_eq!(name, "var");
                assert!(global);
            }
            _ => panic!("Expected VarWithModifier with Replace, got {:?}", expr),
        }
    }

    #[test]
    fn parse_string_length() {
        let expr = Parser::new("${#var}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::StringLength,
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!("Expected VarWithModifier with StringLength, got {:?}", expr),
        }
    }

    #[test]
    fn parse_legacy_tail_still_works() {
        let expr = Parser::new("${var:t}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Tail,
            } => {
                assert_eq!(name, "var");
            }
            _ => panic!("Expected VarWithModifier with Tail, got {:?}", expr),
        }
    }

    #[test]
    fn parse_negative_substring() {
        // A space after `:` marks a signed substring offset (`${var: -3:5}`).
        let expr = Parser::new("${var: -3:5}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Substring { offset, length },
            } => {
                assert_eq!(name, "var");
                assert_eq!(*offset, -3i64);
                assert_eq!(*length, Some(5u64));
            }
            _ => panic!("Expected VarWithModifier with Substring, got {:?}", expr),
        }
    }

    #[test]
    fn parse_double_colon_dash_is_default() {
        // `${var:-N}` is the POSIX default form, even for a numeric word.
        let expr = Parser::new("${var:-3}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Default(_),
            } => assert_eq!(name, "var"),
            _ => panic!("Expected Default modifier, got {:?}", expr),
        }
    }

    #[test]
    fn parse_arithmetic_expansion() {
        let expr = Parser::new("$((1 + 2))").parse_expr().unwrap();
        match expr.unpack() {
            // The body is shell arithmetic text, expanded then evaluated.
            Expr::ArithmeticExpansion(inner) => {
                assert!(matches!(inner.unpack(), Expr::String(_)));
            }
            _ => panic!("Expected ArithmeticExpansion, got {:?}", expr),
        }
    }

    #[test]
    fn parse_arithmetic_with_variable() {
        let expr = Parser::new("$((x * 2))").parse_expr().unwrap();
        match expr.unpack() {
            // The body is shell arithmetic text, expanded then evaluated.
            Expr::ArithmeticExpansion(inner) => {
                assert!(matches!(inner.unpack(), Expr::String(_)));
            }
            _ => panic!("Expected ArithmeticExpansion, got {:?}", expr),
        }
    }

    #[test]
    fn parse_arithmetic_nested() {
        let expr = Parser::new("$(((2 + 3) * 4))").parse_expr().unwrap();
        match expr.unpack() {
            // The body is shell arithmetic text, expanded then evaluated.
            Expr::ArithmeticExpansion(inner) => {
                assert!(matches!(inner.unpack(), Expr::String(_)));
            }
            _ => panic!("Expected ArithmeticExpansion, got {:?}", expr),
        }
    }

    #[test]
    fn parse_arithmetic_with_spaces() {
        // Space between (( and inner expr should be handled
        let expr = Parser::new("$(( 1 + 2 ))").parse_expr().unwrap();
        match expr.unpack() {
            // The body is shell arithmetic text, expanded then evaluated.
            Expr::ArithmeticExpansion(inner) => {
                assert!(matches!(inner.unpack(), Expr::String(_)));
            }
            _ => panic!("Expected ArithmeticExpansion, got {:?}", expr),
        }
    }

    #[test]
    fn parse_arithmetic_nested_with_spaces() {
        // Parenthesized sub-expression with space after ((
        let expr = Parser::new("$(( ($x + 5) * 2 ))").parse_expr().unwrap();
        match expr.unpack() {
            // The body is shell arithmetic text, expanded then evaluated.
            Expr::ArithmeticExpansion(inner) => {
                assert!(matches!(inner.unpack(), Expr::String(_)));
            }
            _ => panic!("Expected ArithmeticExpansion, got {:?}", expr),
        }
    }

    #[test]
    fn parse_cmd_substitution_still_works() {
        let stmts = Parser::new("echo $(pwd)").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
    }

    #[test]
    fn test_brace_expansion_regression() {
        // Map literal vs brace expansion
        let stmts = Parser::new("echo {x: 1}").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(p) = expr.unpack() {
                assert!(matches!(p.stages[0], PipelineStage::CommandCall { .. }));
                if let PipelineStage::CommandCall { args, .. } = &p.stages[0] {
                    assert!(matches!(args[0].unpack(), Expr::Map(_)));
                }
            }
        }

        // Brace expansion range
        let stmts2 = Parser::new("echo {a..z}").parse_statements().unwrap();
        assert_eq!(stmts2.len(), 1);

        // Brace expansion list
        let stmts3 = Parser::new("echo {x,y}").parse_statements().unwrap();
        assert_eq!(stmts3.len(), 1);
    }

    #[test]
    fn test_npm_scope_package_arg() {
        // `npm install -g @opencode-ai/cli@next` — scope specifier with `@`
        // must parse as a single literal argument, not a parse error.
        let mut p = Parser::new("npm install -g @opencode-ai/cli@next");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1, "expected one statement, got: {:?}", stmts);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "npm");
                    assert_eq!(args.len(), 3);
                    assert_eq!(
                        args[2],
                        Expr::String(vec![StringPart::unquoted(
                            "@opencode-ai/cli@next".to_string()
                        )])
                    );
                    return;
                }
            }
        }
        panic!("Expected CommandCall stage, got {:?}", stmts);
    }

    #[test]
    fn test_at_prefix_args_are_literal_strings() {
        // `echo @json` passes a literal "@json" to the command — boundary
        // operators are only recognized at the start of a pipeline stage.
        let mut p = Parser::new("echo @json");
        let stmts = p.parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] {
                    assert_eq!(args.len(), 1);
                    assert_eq!(
                        args[0],
                        Expr::String(vec![StringPart::unquoted("@json".to_string())])
                    );
                    return;
                }
            }
        }
        panic!("Expected CommandCall stage, got {:?}", stmts);
    }

    #[test]
    fn test_scp_user_host_arg_stays_single_token() {
        // `scp user@host:path` — the `@` mid-token must not split the arg.
        let mut p = Parser::new("scp user@github.com:notes.txt ./");
        let stmts = p.parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { name, args, .. } = &pipeline.stages[0] {
                    assert_eq!(name, "scp");
                    assert_eq!(args.len(), 2);
                    assert_eq!(
                        args[0],
                        Expr::String(vec![StringPart::unquoted(
                            "user@github.com:notes.txt".to_string()
                        )])
                    );
                    return;
                }
            }
        }
        panic!("Expected CommandCall stage, got {:?}", stmts);
    }

    #[test]
    fn test_boundary_operator_still_parses_at_stage_start() {
        // `@` as a boundary serialization operator at the start of a pipeline
        // stage must be unaffected by the command-arg literal handling.
        let mut p = Parser::new("ls | @json");
        let stmts = p.parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 2);
                assert!(matches!(
                    pipeline.stages[1],
                    PipelineStage::BoundaryOperator {
                        format: SerializationFormat::Json
                    }
                ));
                return;
            }
        }
        panic!("Expected Pipeline with boundary operator, got {:?}", stmts);
    }

    /// Parse `echo <input>` and assert the resulting CommandCall args are
    /// exactly the expected literal strings (never a parse error).
    fn assert_echo_args(input: &str, expected: &[&str]) {
        let mut p = Parser::new(&format!("echo {input}"));
        let stmts = p
            .parse_statements()
            .unwrap_or_else(|e| panic!("`echo {input}` failed to parse: {e}"));
        assert_eq!(stmts.len(), 1, "`echo {input}`: expected 1 statement");
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 1);
                if let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] {
                    let got: Vec<String> =
                        args.iter()
                            .map(|a| match a.unpack() {
                                // The argument's text, however many fragments its
                                // quoting produced.
                                Expr::String(parts) => StringPart::literal_text(parts)
                                    .unwrap_or_else(|| format!("{a:?}")),
                                Expr::Ident(name) => name.clone(),
                                other => format!("{other:?}"),
                            })
                            .collect();
                    let want: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
                    assert_eq!(got, want, "`echo {input}` args mismatch");
                    return;
                }
            }
        }
        panic!("`echo {input}`: expected CommandCall stage, got {stmts:?}");
    }

    #[test]
    fn test_special_chars_in_command_args_are_literal() {
        // Regression guard: any non-structural character in command-arg
        // position must parse as a literal bare word, never E004 "Expected
        // identifier". See `npm install -g @opencode-ai/cli@next`.
        assert_echo_args(",foo", &[",foo"]);
        assert_echo_args(":foo", &[":foo"]);
        assert_echo_args("a,b", &["a,b"]);
        assert_echo_args("a%b", &["a%b"]);
        assert_echo_args(r"a\b", &[r"a\b"]);
        assert_echo_args("a]b", &["a]b"]);
        assert_echo_args("file~", &["file~"]);
        assert_echo_args("foo~", &["foo~"]);
        assert_echo_args("a~b", &["a~b"]);
        assert_echo_args("a@b", &["a@b"]);
        assert_echo_args("user@host:path", &["user@host:path"]);
        assert_echo_args("@opencode-ai/cli@next", &["@opencode-ai/cli@next"]);
        assert_echo_args("file ~", &["file", "~"]);
        assert_echo_args("a{b}", &["a{b}"]);
        assert_echo_args("~", &["~"]);
    }

    #[test]
    fn test_command_words_do_not_become_operations_or_member_access() {
        assert_echo_args("2026-09-20", &["2026-09-20"]);
        assert_echo_args("1+2", &["1+2"]);
        assert_echo_args("13.32.09.png", &["13.32.09.png"]);
        assert_echo_args("foo.bar", &["foo.bar"]);
        assert_echo_args(r"foo\ bar", &["foo bar"]);
        assert_echo_args(r"\;", &[";"]);
    }

    #[test]
    fn test_plus_signs_in_command_names_are_preserved() -> Result<(), String> {
        for (input, expected_name, expected_args) in [
            (
                "clang++ -std=c++23 proof.cpp",
                "clang++",
                &["-std=c++23", "proof.cpp"][..],
            ),
            (
                "c++ -x c++ proof.cpp",
                "c++",
                &["-x", "c++", "proof.cpp"][..],
            ),
        ] {
            let stmts = Parser::new(input)
                .parse_statements()
                .map_err(|error| error.to_string())?;
            let stmt = stmts
                .first()
                .ok_or_else(|| format!("expected a statement for `{input}`"))?
                .unpack();
            let expr = match stmt {
                Stmt::Expr(expr) => expr.unpack(),
                other => {
                    return Err(format!(
                        "expected command expression for `{input}`, got {other:?}"
                    ));
                }
            };
            let pipeline = match expr {
                Expr::Pipeline(pipeline) => pipeline,
                other => return Err(format!("expected pipeline for `{input}`, got {other:?}")),
            };
            let stage = pipeline
                .stages
                .first()
                .ok_or_else(|| format!("expected a pipeline stage for `{input}`"))?;
            let (name, args) = match stage {
                PipelineStage::CommandCall { name, args, .. } => (name, args),
                other => {
                    return Err(format!(
                        "expected command call for `{input}`, got {other:?}"
                    ));
                }
            };

            assert_eq!(name, expected_name, "command name for `{input}`");
            let actual_args: Vec<String> = args
                .iter()
                .map(|arg| match arg.unpack() {
                    Expr::String(parts) => StringPart::literal_text(parts)
                        .ok_or_else(|| format!("non-literal argument: {arg:?}")),
                    other => Err(format!("unexpected argument: {other:?}")),
                })
                .collect::<Result<_, _>>()?;
            assert_eq!(actual_args, expected_args, "arguments for `{input}`");
        }
        Ok(())
    }

    #[test]
    fn test_escaped_path_with_spaces_is_one_command_argument() {
        let input = r"ls /var/folders/nw/n7d16zv95_9fyvhl5n57v7hh0000gn/T/TemporaryItems/NSIRD_screencaptureui_K3f6Md/Screenshot\ 2026-09-20\ at\ 13.32.09.png";
        let stmts = Parser::new(input).parse_statements().unwrap();
        let Stmt::Expr(expr) = stmts[0].unpack() else {
            panic!("expected command expression");
        };
        let Expr::Pipeline(pipeline) = expr.unpack() else {
            panic!("expected pipeline");
        };
        let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] else {
            panic!("expected command call");
        };
        assert_eq!(args.len(), 1, "expected one path argument, got {args:?}");
        // One argument whose value is the path. The escaped spaces are separate
        // fragments now — that is the point of tracking provenance — but they
        // must still concatenate back to exactly this text, and they must be
        // marked literal rather than pattern syntax.
        let Expr::String(parts) = args[0].unpack() else {
            panic!("expected string argument, got {:?}", args[0]);
        };
        assert_eq!(
            StringPart::literal_text(parts).as_deref(),
            Some(
                "/var/folders/nw/n7d16zv95_9fyvhl5n57v7hh0000gn/T/TemporaryItems/NSIRD_screencaptureui_K3f6Md/Screenshot 2026-09-20 at 13.32.09.png"
            )
        );
        assert!(
            parts.iter().any(|p| p.quote() == QuoteKind::Escaped),
            "escaped spaces must be recorded as literal, got {parts:?}"
        );
    }

    #[test]
    fn test_escaped_redirection_path_is_one_argument() {
        let stmts = Parser::new(r"echo data > /tmp/output\ file.txt")
            .parse_statements()
            .unwrap();
        let Stmt::Expr(expr) = stmts[0].unpack() else {
            panic!("expected command expression");
        };
        let Expr::Pipeline(pipeline) = expr.unpack() else {
            panic!("expected pipeline");
        };
        assert!(pipeline.stages.iter().any(|stage| matches!(
            stage,
            PipelineStage::Write {
                path: Expr::String(parts),
                ..
            } if parts == &vec![StringPart::unquoted("/tmp/output file.txt".to_string())]
        )));
    }

    #[test]
    fn test_brace_expansion_adjacent_to_word() {
        // `file{1,2}` expands to file1 file2, like bash — `{` directly after
        // an identifier must be part of the word, not a map-literal separator.
        let mut p = Parser::new("echo file{1,2}");
        let stmts = p.parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] {
                    assert_eq!(args.len(), 2, "expected 2 expanded args, got {:?}", args);
                    assert_eq!(
                        args[0],
                        Expr::String(vec![StringPart::unquoted("file1".to_string())])
                    );
                    assert_eq!(
                        args[1],
                        Expr::String(vec![StringPart::unquoted("file2".to_string())])
                    );
                    return;
                }
            }
        }
        panic!("Expected CommandCall stage, got {:?}", stmts);
    }

    #[test]
    fn test_regex_match_operator_still_works_in_expressions() {
        // `~` remains the regex-match operator outside command-arg mode.
        let mut p = Parser::new(r#"let m = "hello" ~ "^h""#);
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Let { expr, .. } = stmts[0].unpack() {
            assert!(matches!(
                expr.unpack(),
                Expr::BinaryOp {
                    op: BinOp::ReMatch,
                    ..
                }
            ));
        } else {
            panic!("Expected Stmt::Let");
        }
    }

    #[test]
    fn test_and_binds_tighter_than_or() {
        // `a or b and c` must parse as `a or (b and c)`, not `(a or b) and c`.
        let mut p = Parser::new("let x = a or b and c");
        let stmts = p.parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        let Stmt::Let { expr, .. } = stmts[0].unpack() else {
            panic!("Expected Stmt::Let");
        };
        match expr.unpack() {
            Expr::BinaryOp {
                op: BinOp::Or,
                lhs,
                rhs,
                ..
            } => {
                assert_eq!(lhs.unpack(), &Expr::Ident("a".to_string()));
                assert!(
                    matches!(rhs.unpack(), Expr::BinaryOp { op: BinOp::And, .. }),
                    "expected `and` to bind tighter than `or`, got {:?}",
                    rhs
                );
            }
            other => panic!("Expected `or` at the root, got {:?}", other),
        }
    }

    #[test]
    fn test_comparison_binds_tighter_than_boolean_operators() {
        // `a == 1 and b == 2` must parse as `(a == 1) and (b == 2)`.
        let mut p = Parser::new("let x = a == 1 and b == 2");
        let stmts = p.parse_statements().unwrap();
        let Stmt::Let { expr, .. } = stmts[0].unpack() else {
            panic!("Expected Stmt::Let");
        };
        match expr.unpack() {
            Expr::BinaryOp {
                op: BinOp::And,
                lhs,
                rhs,
                ..
            } => {
                assert!(matches!(lhs.unpack(), Expr::BinaryOp { op: BinOp::Eq, .. }));
                assert!(matches!(rhs.unpack(), Expr::BinaryOp { op: BinOp::Eq, .. }));
            }
            other => panic!("Expected `and` at the root, got {:?}", other),
        }
    }

    #[test]
    fn test_logical_ops_are_boolean_in_expression_context() {
        // The documented example must parse as one boolean expression.
        let stmts = Parser::new("let ok = !false && (a or b)")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        let Stmt::Let { expr, .. } = stmts[0].unpack() else {
            panic!("Expected Stmt::Let");
        };
        assert!(
            matches!(expr.unpack(), Expr::BinaryOp { op: BinOp::And, .. }),
            "expected `&&` to be a boolean operator, got {:?}",
            expr
        );

        let stmts = Parser::new("let ok = a || b").parse_statements().unwrap();
        let Stmt::Let { expr, .. } = stmts[0].unpack() else {
            panic!("Expected Stmt::Let");
        };
        assert!(matches!(
            expr.unpack(),
            Expr::BinaryOp { op: BinOp::Or, .. }
        ));
    }

    #[test]
    fn test_statement_level_and_chains_on_exit_status() {
        // At statement level `&&`/`||` keep shell exit-status semantics.
        let stmts = Parser::new("cargo build && cargo test")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        assert!(matches!(stmts[0].unpack(), Stmt::And(..)));

        let stmts = Parser::new("a || b").parse_statements().unwrap();
        assert!(matches!(stmts[0].unpack(), Stmt::Or(..)));
    }

    #[test]
    fn test_bare_identifier_member_access() {
        // `a.b` in expression position is field access, not the string "a.b".
        let stmts = Parser::new("let x = user.name").parse_statements().unwrap();
        let Stmt::Let { expr, .. } = stmts[0].unpack() else {
            panic!("Expected Stmt::Let");
        };
        match expr.unpack() {
            Expr::MemberAccess { expr, member } => {
                assert_eq!(expr.unpack(), &Expr::Ident("user".to_string()));
                assert_eq!(member, "name");
            }
            other => panic!("Expected MemberAccess, got {other:?}"),
        }
    }

    #[test]
    fn test_error_spans_use_byte_offsets() {
        // `ü` is two bytes (char index 4, byte offset 4, and the `)` after it is
        // char 8 but byte 9). Spans are byte offsets, so the reported
        // offset must be 9 or diagnostics would mis-point on non-ASCII input.
        let err = Parser::new("let ü = )").parse_statements().unwrap_err();
        assert_eq!(
            err.span().offset(),
            9,
            "spans must be byte offsets, not char indices"
        );
    }

    #[test]
    fn test_process_substitution_with_redirect() {
        // A redirect inside the substitution body must parse.
        let result = Parser::new(r#"diff >(cat > /tmp/out) <(cat)"#).parse_statements();
        assert!(
            result.is_ok(),
            "redirect inside process substitution must parse: {:?}",
            result.err()
        );
    }

    #[test]
    fn test_raw_string_argument() {
        // `grep r"\.tmp$"` — a raw string in command-argument position.
        let stage = last_stage_of(r#"ls | grep r"\.tmp$""#);
        let PipelineStage::CommandCall { name, args, .. } = &stage else {
            panic!("Expected command call, got {stage:?}");
        };
        assert_eq!(name, "grep");
        assert_eq!(args.len(), 1);
        assert_eq!(
            args[0].unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: r"\.tmp$".to_string(),
                quote: QuoteKind::Single,
            }])
        );
    }

    #[test]
    fn test_command_arg_dotted_path_stays_string() {
        // A dotted token in command-argument position is still a path string.
        let stage = last_stage_of("cat app.toml");
        let PipelineStage::CommandCall { args, .. } = &stage else {
            panic!("Expected CommandCall, got {stage:?}");
        };
        assert_eq!(
            args[0].unpack(),
            &Expr::String(vec![StringPart::unquoted("app.toml".to_string())])
        );
    }

    #[test]
    fn test_raw_string_literal() {
        let stmts = Parser::new(r#"let re = r"\.rs$""#)
            .parse_statements()
            .unwrap();
        let Stmt::Let { expr, .. } = stmts[0].unpack() else {
            panic!("Expected Stmt::Let");
        };
        assert_eq!(
            expr.unpack(),
            &Expr::String(vec![StringPart::Lit {
                text: r"\.rs$".to_string(),
                quote: QuoteKind::Single,
            }])
        );
    }

    #[test]
    fn test_triple_single_quoted_string_is_raw_and_dedented() {
        let stmts = Parser::new("let x = '''\n    hello\n    world\n    '''")
            .parse_statements()
            .unwrap();
        let Stmt::Let { expr, .. } = stmts[0].unpack() else {
            panic!("Expected Stmt::Let");
        };
        match expr.unpack() {
            Expr::MultiLineString { parts, .. } => {
                assert_eq!(
                    parts,
                    &vec![StringPart::Lit {
                        text: "hello\nworld".to_string(),
                        quote: QuoteKind::Single,
                    }]
                );
            }
            other => panic!("Expected MultiLineString, got {other:?}"),
        }
    }

    #[test]
    fn test_single_quoted_args_are_raw_strings() {
        // Single quotes are raw strings and must not be retyped to Bool/Int/Null
        // the way unquoted bare words are.
        for src in [
            "echo 'true'",
            "echo 'false'",
            "echo 'null'",
            "echo '123'",
            "echo '3.14'",
        ] {
            let stmts = Parser::new(src).parse_statements().unwrap();
            let Stmt::Expr(expr) = stmts[0].unpack() else {
                panic!("{src}: expected expression statement");
            };
            let Expr::Pipeline(pipeline) = expr.unpack() else {
                panic!("{src}: expected pipeline");
            };
            let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] else {
                panic!("{src}: expected command call");
            };
            assert!(
                matches!(&args[0], Expr::String(parts)
                    if matches!(parts.as_slice(), [StringPart::Lit { .. }])),
                "{src}: quoted argument must stay a string, got {:?}",
                args[0]
            );
        }
    }

    fn last_stage_of(src: &str) -> PipelineStage {
        let stmts = Parser::new(src)
            .with_source(std::sync::Arc::new(crate::span::SourceFile::command_line(
                src,
            )))
            .parse_statements()
            .unwrap();
        let pipeline = match stmts.first().map(|s| s.unpack()) {
            Some(Stmt::Expr(e)) => match e.unpack() {
                Expr::Pipeline(p) => p.clone(),
                other => panic!("{src}: expected pipeline, got {other:?}"),
            },
            other => panic!("{src}: expected expression statement, got {other:?}"),
        };
        pipeline.stages.last().unwrap().clone()
    }

    #[test]
    fn test_pipeline_keyword_with_flag_is_external_command() {
        // Documented rule: a reserved stage keyword immediately followed by a
        // `-flag` is an external command, not the built-in stage.
        for (src, expected) in [
            ("ps | map -x", "map"),
            ("ps | filter -x", "filter"),
            ("ps | count --help", "count"),
            ("ps | limit -1", "limit"),
            ("ps | grep -E", "grep"),
        ] {
            let stage = last_stage_of(src);
            assert!(
                matches!(&stage, PipelineStage::CommandCall { name, .. } if name == expected),
                "{src}: expected external command `{expected}`, got {stage:?}"
            );
        }
    }

    #[test]
    fn test_pipeline_keyword_without_flag_is_stage() {
        assert!(matches!(last_stage_of("ps | count"), PipelineStage::Count));
        assert!(matches!(
            last_stage_of("ps | map pid command"),
            PipelineStage::Map { .. }
        ));
        assert!(matches!(
            last_stage_of("ps | limit 10"),
            PipelineStage::Limit { .. }
        ));
    }

    #[test]
    fn test_typed_declarations_carry_constraints() {
        let stmts = Parser::new("let port: Int = 8080")
            .parse_statements()
            .unwrap();
        match stmts[0].unpack() {
            Stmt::Let {
                ty: Some(TypeConstraint::Primitive(name)),
                ..
            } => assert_eq!(name, "Int"),
            other => panic!("expected a typed let, got {other:?}"),
        }

        let stmts = Parser::new("local cfg: { host: String, .. } = {}")
            .parse_statements()
            .unwrap();
        match stmts[0].unpack() {
            Stmt::Local {
                ty: Some(TypeConstraint::Structural { fields, rest, .. }),
                ..
            } => {
                assert_eq!(fields.len(), 1);
                assert!(rest, "'..' must be recorded on the constraint");
            }
            other => panic!("expected a typed local, got {other:?}"),
        }
    }

    #[test]
    fn for_iterates_what_its_braces_expand_to() {
        let iterable = |source: &str| match Parser::new(source).parse_statements() {
            Ok(stmts) => match stmts[0].unpack() {
                Stmt::For { iter, .. } => iter.unpack().clone(),
                other => panic!("expected a for loop, got {other:?}"),
            },
            Err(error) => panic!("{source}: {error}"),
        };
        assert!(matches!(iterable("for i in {1..3} { }"), Expr::Range(_)));
        assert!(matches!(iterable("for i in {5..5} { }"), Expr::Range(r) if r.len() == 1));
        match iterable("for i in {07..07} { }") {
            Expr::List(items) => assert_eq!(items.len(), 1),
            other => panic!("expected one padded word, got {other:?}"),
        }
        match iterable("for i in {a,b} { }") {
            Expr::List(items) => assert_eq!(items.len(), 2),
            other => panic!("expected two words, got {other:?}"),
        }
    }

    #[test]
    fn a_raw_string_opens_only_at_the_start_of_a_word() {
        let args = |source: &str| match last_stage_of(source) {
            PipelineStage::CommandCall { args, .. } => args,
            other => panic!("expected a command, got {other:?}"),
        };
        let words = args(r#"echo bar"y" r"a\b""#);
        assert_eq!(
            words[0],
            Expr::String(vec![
                StringPart::Lit {
                    text: "bar".into(),
                    quote: QuoteKind::Unquoted
                },
                StringPart::Lit {
                    text: "y".into(),
                    quote: QuoteKind::Double
                },
            ])
        );
        assert_eq!(
            words[1],
            Expr::String(vec![StringPart::Lit {
                text: r"a\b".into(),
                quote: QuoteKind::Single
            }])
        );
    }

    #[test]
    fn a_value_here_document_reads_its_body_after_earlier_command_bodies() {
        let stmts = Parser::new("cat <<A; let x = <<B\nfirst\nA\nsecond\nB\n")
            .parse_statements()
            .expect("parse");
        let text = format!("{stmts:?}");
        let command = text.find("\"first\\n\"").expect("command body");
        let value = text.find("\"second\\n\"").expect("value body");
        assert!(command < value, "{text}");
    }

    #[test]
    fn map_projections_end_with_the_line() {
        let stmts = Parser::new("ps | map pid command\necho done")
            .parse_statements()
            .expect("parse");
        assert_eq!(stmts.len(), 2, "{stmts:?}");
    }

    #[test]
    fn a_name_read_against_a_record_keeps_where_it_was_written() {
        let located = |expr: &Expr| match expr {
            Expr::Spanned { expr, span } => match expr.as_ref() {
                Expr::Ident(name) => Some((name.clone(), span.offset(), span.len())),
                _ => None,
            },
            _ => None,
        };

        let PipelineStage::Map { projections } = last_stage_of("ls | map name sise") else {
            panic!("expected a map stage");
        };
        assert_eq!(located(&projections[1]), Some(("sise".to_string(), 14, 4)));

        let PipelineStage::Filter { condition } = last_stage_of("ls | filter sise > 1") else {
            panic!("expected a filter stage");
        };
        let Expr::BinaryOp { lhs, .. } = condition.unpack() else {
            panic!("expected a comparison");
        };
        assert_eq!(located(lhs), Some(("sise".to_string(), 12, 4)));

        let PipelineStage::Sort { span, .. } = last_stage_of("ls | sort sise desc") else {
            panic!("expected a sort stage");
        };
        assert_eq!((span.offset(), span.len()), (10, 4));
    }

    #[test]
    fn test_map_projections_include_paths_and_expressions() {
        // A bare field list stays a list of identifiers.
        let stage = last_stage_of("ps | map pid command");
        let PipelineStage::Map { projections } = &stage else {
            panic!("expected a map stage, got {stage:?}");
        };
        assert_eq!(projections.len(), 2);
        assert!(matches!(projections[0].unpack(), Expr::Ident(name) if name == "pid"));

        // A dotted path reaches a nested field.
        let stage = last_stage_of("ps | map meta.region");
        let PipelineStage::Map { projections } = &stage else {
            panic!("expected a map stage, got {stage:?}");
        };
        match projections[0].unpack() {
            Expr::MemberAccess { expr, member } => {
                assert!(matches!(expr.unpack(), Expr::Ident(root) if root == "meta"));
                assert_eq!(member, "region");
            }
            other => panic!("expected member access, got {other:?}"),
        }

        // A parenthesized projection is a value expression: its bare words
        // name fields rather than commands.
        let stage = last_stage_of("ps | map pid (cpu / 100.0)");
        let PipelineStage::Map { projections } = &stage else {
            panic!("expected a map stage, got {stage:?}");
        };
        assert_eq!(projections.len(), 2);
        match projections[1].unpack() {
            Expr::BinaryOp { lhs, .. } => {
                assert!(matches!(lhs.unpack(), Expr::Ident(name) if name == "cpu"));
            }
            other => panic!("expected an arithmetic projection, got {other:?}"),
        }
    }

    #[test]
    fn test_quoted_brace_interp_bare_ident_is_variable_ref() {
        // `"a{b}"` — a bare identifier inside `{...}` string interpolation is a
        // variable reference, not a command-call pipeline ("Command not found: b").
        let stmts = Parser::new("echo \"a{b}\"").parse_statements().unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] {
                    assert_eq!(args.len(), 1);
                    match &args[0] {
                        Expr::String(parts) => {
                            assert_eq!(parts.len(), 2);
                            assert!(
                                matches!(&parts[0], StringPart::Lit { text: s, .. } if s == "a")
                            );
                            assert!(matches!(
                                &parts[1],
                                StringPart::Expr { expr: e, .. }
                                    if matches!(e.unpack(), Expr::Ident(n) if n == "b")
                            ));
                        }
                        other => panic!("Expected String arg, got {:?}", other),
                    }
                    return;
                }
            }
        }
        panic!("Expected CommandCall stage, got {:?}", stmts);
    }

    #[test]
    fn test_quoted_param_modifiers_in_string() {
        // `${var:+alt}` / `${var:-alt}` inside double quotes parse through the
        // braced-variable grammar (modifiers), not a bare-expression pipeline.
        let stmts = Parser::new("echo \"${var:+alt}\"")
            .parse_statements()
            .unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] {
                    assert_eq!(args.len(), 1);
                    match &args[0] {
                        Expr::String(parts) => {
                            assert_eq!(parts.len(), 1);
                            assert!(matches!(
                                &parts[0],
                                StringPart::Expr { expr: e, .. }
                                    if matches!(
                                        e.unpack(),
                                        Expr::VarWithModifier {
                                            name,
                                            modifier: ParamModifier::Alternate(_)
                                        } if name == "var"
                                    )
                            ));
                        }
                        other => panic!("Expected String arg, got {:?}", other),
                    }
                } else {
                    panic!("Expected CommandCall stage, got {:?}", pipeline);
                }
            } else {
                panic!("Expected Pipeline expr, got {:?}", expr);
            }
        } else {
            panic!("Expected Expr stmt, got {:?}", stmts);
        }

        let stmts = Parser::new("echo \"${var:-alt}\"")
            .parse_statements()
            .unwrap();
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                if let PipelineStage::CommandCall { args, .. } = &pipeline.stages[0] {
                    match &args[0] {
                        Expr::String(parts) => {
                            assert!(matches!(
                                &parts[0],
                                StringPart::Expr { expr: e, .. }
                                    if matches!(
                                        e.unpack(),
                                        Expr::VarWithModifier {
                                            name,
                                            modifier: ParamModifier::Default(_)
                                        } if name == "var"
                                    )
                            ));
                        }
                        other => panic!("Expected String arg, got {:?}", other),
                    }
                    return;
                }
            }
        }
        panic!("Expected CommandCall stage, got {:?}", stmts);
    }

    #[test]
    fn test_modifier_value_is_literal_not_command() {
        // `${var:+alt}` — the alternate value is a literal word, not a command.
        let expr = Parser::new("${var:+alt}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Alternate(alt_expr),
            } => {
                assert_eq!(name, "var");
                match alt_expr.unpack() {
                    Expr::String(parts) => {
                        assert_eq!(parts.len(), 1);
                        assert!(matches!(&parts[0], StringPart::Lit { text: s, .. } if s == "alt"));
                    }
                    other => panic!("Expected literal String value, got {:?}", other),
                }
            }
            _ => panic!("Expected VarWithModifier with Alternate, got {:?}", expr),
        }

        // `${var:-fallback}` — same for the default value.
        let expr = Parser::new("${var:-fallback}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Default(default_expr),
            } => {
                assert_eq!(name, "var");
                match default_expr.unpack() {
                    Expr::String(parts) => {
                        assert_eq!(parts.len(), 1);
                        assert!(
                            matches!(&parts[0], StringPart::Lit { text: s, .. } if s == "fallback")
                        );
                    }
                    other => panic!("Expected literal String default, got {:?}", other),
                }
            }
            _ => panic!("Expected VarWithModifier with Default, got {:?}", expr),
        }
    }

    #[test]
    fn test_modifier_value_interpolation() {
        // Modifier values still support $var interpolation: `${var:+$other}`.
        let expr = Parser::new("${var:+$other}").parse_expr().unwrap();
        match expr.unpack() {
            Expr::VarWithModifier {
                name,
                modifier: ParamModifier::Alternate(alt_expr),
            } => {
                assert_eq!(name, "var");
                match alt_expr.unpack() {
                    Expr::String(parts) => {
                        assert_eq!(parts.len(), 1);
                        assert!(matches!(
                            &parts[0],
                            StringPart::Expr { expr: e, .. } if matches!(e.unpack(), Expr::Variable(v) if v == "other")
                        ));
                    }
                    other => panic!("Expected interpolated String value, got {:?}", other),
                }
            }
            _ => panic!("Expected VarWithModifier with Alternate, got {:?}", expr),
        }
    }

    #[test]
    fn test_parse_input_redirection() {
        let stmts = Parser::new("cat < input.txt").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 2);
                assert!(matches!(
                    &pipeline.stages[0],
                    PipelineStage::CommandCall { .. }
                ));
                assert!(matches!(&pipeline.stages[1], PipelineStage::Read { .. }));
                assert!(pipeline.boundaries.is_empty());
                return;
            }
        }
        panic!("Expected pipeline with Read stage, got {:?}", stmts);
    }

    #[test]
    fn test_parse_input_and_output_redirection() {
        let stmts = Parser::new("cat foo < in.txt > out.txt")
            .parse_statements()
            .unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 3);
                assert!(matches!(
                    &pipeline.stages[0],
                    PipelineStage::CommandCall { .. }
                ));
                assert!(matches!(&pipeline.stages[1], PipelineStage::Read { .. }));
                assert!(matches!(&pipeline.stages[2], PipelineStage::Write { .. }));
                assert!(pipeline.boundaries.is_empty());
                return;
            }
        }
        panic!(
            "Expected pipeline with Read, CommandCall, Write stages, got {:?}",
            stmts
        );
    }

    #[test]
    fn test_parse_explicit_fd0_input_redirection() {
        let stmts = Parser::new("cat foo 0< in.txt").parse_statements().unwrap();
        assert_eq!(stmts.len(), 1);
        if let Stmt::Expr(expr) = stmts[0].unpack() {
            if let Expr::Pipeline(pipeline) = expr.unpack() {
                assert_eq!(pipeline.stages.len(), 2);
                assert!(matches!(
                    &pipeline.stages[0],
                    PipelineStage::CommandCall { .. }
                ));
                assert!(matches!(&pipeline.stages[1], PipelineStage::Read { .. }));
                assert!(pipeline.boundaries.is_empty());
                return;
            }
        }
        panic!("Expected pipeline with Read stage, got {:?}", stmts);
    }

    #[test]
    fn test_parse_preserves_pipeline_boundaries_around_redirections() {
        let left = Parser::new("echo x > left | echo y")
            .parse_statements()
            .unwrap();
        let right = Parser::new("echo x | > right echo y")
            .parse_statements()
            .unwrap();

        fn extract_pipeline(stmts: &[Stmt]) -> &Pipeline {
            match stmts[0].unpack() {
                Stmt::Expr(expr) => match expr.unpack() {
                    Expr::Pipeline(pipeline) => pipeline,
                    other => panic!("expected pipeline, got {other:?}"),
                },
                other => panic!("expected expression statement, got {other:?}"),
            }
        }

        let left = extract_pipeline(&left);
        let right = extract_pipeline(&right);
        assert_eq!(left.boundaries, vec![2]);
        assert_eq!(right.boundaries, vec![1]);
        assert!(matches!(left.stages[1], PipelineStage::Write { .. }));
        assert!(matches!(right.stages[1], PipelineStage::Write { .. }));
    }

    #[test]
    fn hash_stage_rejects_xof_output_over_shell_limit() {
        let source = format!(
            "echo input | hash -a xof -o {}",
            MAX_HASH_XOF_OUTPUT_BYTES + 1
        );
        assert!(Parser::new(&source).parse_statements().is_err());
    }

    #[test]
    fn hash_stage_accepts_xof_output_at_shell_limit() {
        let source = format!("echo input | hash -a xof -o {MAX_HASH_XOF_OUTPUT_BYTES}");
        assert!(Parser::new(&source).parse_statements().is_ok());
    }

    #[test]
    fn hash_stage_rejects_negative_xof_output() {
        assert!(
            Parser::new("echo input | hash -a xof -o -1")
                .parse_statements()
                .is_err()
        );
    }

    /// Every here-document body reachable from `stmt`, in source order.
    ///
    /// The production attach step walks the same AST; having the test walk it
    /// independently catches a body that production attached to the wrong
    /// stage, not merely one that failed to attach.
    fn heredoc_bodies(stmt: &Stmt) -> Vec<String> {
        let mut out = Vec::new();
        collect_stmt_heredocs(stmt, &mut out);
        out
    }

    fn collect_stmt_heredocs(stmt: &Stmt, out: &mut Vec<String>) {
        match stmt.unpack() {
            Stmt::And(lhs, rhs) | Stmt::Or(lhs, rhs) => {
                collect_stmt_heredocs(lhs, out);
                collect_stmt_heredocs(rhs, out);
            }
            Stmt::Background(inner) => collect_stmt_heredocs(inner, out),
            Stmt::Expr(expr) => collect_expr_heredocs(expr, out),
            Stmt::Local {
                expr: Some(expr), ..
            }
            | Stmt::Let { expr, .. }
            | Stmt::Assign { expr, .. }
            | Stmt::Update { expr, .. }
            | Stmt::Source { path: expr, .. }
            | Stmt::Return(expr) => collect_expr_heredocs(expr, out),
            Stmt::Exit(Some(expr)) => collect_expr_heredocs(expr, out),
            Stmt::While { condition, body } => {
                collect_expr_heredocs(condition, out);
                for stmt in body {
                    collect_stmt_heredocs(stmt, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                collect_expr_heredocs(iter, out);
                for stmt in body {
                    collect_stmt_heredocs(stmt, out);
                }
            }
            Stmt::FnDef { body, .. } | Stmt::Every { body, .. } => {
                for stmt in body {
                    collect_stmt_heredocs(stmt, out);
                }
            }
            _ => {}
        }
    }

    fn collect_expr_heredocs(expr: &Expr, out: &mut Vec<String>) {
        match expr.unpack() {
            Expr::Pipeline(pipeline) | Expr::InlinePipeline(pipeline) => {
                collect_pipeline_heredocs(pipeline, out);
            }
            Expr::ProcessSubst { pipeline, .. } => collect_pipeline_heredocs(pipeline, out),
            Expr::Substitution(stmts) => {
                for stmt in stmts {
                    collect_stmt_heredocs(stmt, out);
                }
            }
            Expr::String(parts) | Expr::MultiLineString { parts, .. } => {
                for part in parts {
                    if let StringPart::Expr { expr, .. } = part {
                        collect_expr_heredocs(expr, out);
                    }
                }
            }
            Expr::List(items) => {
                for item in items {
                    collect_expr_heredocs(item, out);
                }
            }
            Expr::Map(entries) => {
                for (_, value) in entries {
                    collect_expr_heredocs(value, out);
                }
            }
            Expr::BinaryOp { lhs, rhs, .. } => {
                collect_expr_heredocs(lhs, out);
                collect_expr_heredocs(rhs, out);
            }
            Expr::Not(inner)
            | Expr::Neg(inner)
            | Expr::MemberAccess { expr: inner, .. }
            | Expr::ArithmeticExpansion(inner) => collect_expr_heredocs(inner, out),
            _ => {}
        }
    }

    fn collect_pipeline_heredocs(pipeline: &Pipeline, out: &mut Vec<String>) {
        for stage in &pipeline.stages {
            match stage {
                PipelineStage::Heredoc { content, .. } => out.push(heredoc_text(content)),
                PipelineStage::CommandCall { args, env, .. } => {
                    for (_, value) in env {
                        collect_expr_heredocs(value, out);
                    }
                    for arg in args {
                        collect_expr_heredocs(arg, out);
                    }
                }
                PipelineStage::Filter { condition } => collect_expr_heredocs(condition, out),
                PipelineStage::Map { projections } => {
                    for projection in projections {
                        collect_expr_heredocs(projection, out);
                    }
                }
                PipelineStage::Mark { pattern } => collect_expr_heredocs(pattern, out),
                PipelineStage::Limit { amount } => collect_expr_heredocs(amount, out),
                PipelineStage::Traverse { edge_label } => collect_expr_heredocs(edge_label, out),
                PipelineStage::Write { path, .. } | PipelineStage::Read { path } => {
                    collect_expr_heredocs(path, out);
                }
                PipelineStage::HereString { content } => collect_expr_heredocs(content, out),
                _ => {}
            }
        }
    }

    fn heredoc_text(content: &Expr) -> String {
        match content {
            Expr::RawMultiLineString(text) => text.clone(),
            Expr::MultiLineString { parts, .. } => parts
                .iter()
                .map(|part| match part {
                    StringPart::Lit { text, .. } => text.clone(),
                    StringPart::Expr { .. } => "<expr>".to_string(),
                })
                .collect(),
            other => panic!("unexpected here-document body: {other:?}"),
        }
    }

    #[test]
    fn assignment_command_substitution_reads_one_heredoc_body() {
        // The parser first reads `x=$(...)` as an expression, then re-parses it
        // as a pipeline. The body must be collected once, not once per parse.
        let stmts = Parser::new("x=$(cat <<EOF\nhi\nEOF\n)")
            .parse_statements()
            .expect("valid input");
        assert_eq!(heredoc_bodies(&stmts[0]), vec!["hi\n".to_string()]);
    }

    #[test]
    fn speculative_prefix_assignment_does_not_duplicate_heredoc_bodies() {
        // `VAR=$(...) command` parses the value while deciding whether a
        // command follows. That lookahead must not leave a body behind.
        let stmts = Parser::new("VAR=$(cat <<EOF\nhi\nEOF\n) env")
            .parse_statements()
            .expect("valid input");
        assert_eq!(heredoc_bodies(&stmts[0]), vec!["hi\n".to_string()]);
    }

    #[test]
    fn checkpoint_restores_collected_heredoc_state() {
        // The snapshot is the contract the speculative parses rely on: after a
        // checkpoint is restored, parsing the same input again behaves as if
        // the first parse had never happened.
        let source = "cat <<EOF\nhi\nEOF\n";
        let mut parser = Parser::new(source);
        let checkpoint = parser.checkpoint();
        let first = parser.parse_statements().expect("first parse");
        assert_eq!(heredoc_bodies(&first[0]), vec!["hi\n".to_string()]);
        parser.restore(checkpoint);
        let second = parser.parse_statements().expect("second parse");
        assert_eq!(heredoc_bodies(&second[0]), vec!["hi\n".to_string()]);
    }

    #[test]
    fn heredoc_bodies_stay_with_their_own_statements_after_substitution() {
        // The body after a speculative lookahead used to shift: the second
        // here-document received the first body in release builds.
        let stmts = Parser::new("x=$(cat <<A\none\nA\n)\ncat <<B\ntwo\nB\n")
            .parse_statements()
            .expect("valid input");
        assert_eq!(
            heredoc_bodies(&stmts[0]),
            vec!["one\n".to_string()],
            "substitution body"
        );
        assert_eq!(
            heredoc_bodies(&stmts[1]),
            vec!["two\n".to_string()],
            "following command body"
        );
    }
}

#[cfg(test)]
mod diagnostic_conversion_tests {
    use super::*;
    use crate::diagnostic::Code;
    use crate::span::{SourceFile, SpanRange};
    use std::sync::Arc;

    #[test]
    fn every_parse_error_keeps_its_code_label_and_only_specific_help() {
        let source = Arc::new(SourceFile::new("build.fsh", "echo 'open"));
        let span = Span::new(Arc::clone(&source), SpanRange::new(5, 5));
        let at = |offset, len| Span::new(Arc::clone(&source), SpanRange::new(offset, len));
        let cases = [
            (
                ParseError::UnexpectedEof { span: span.clone() },
                Code::UnexpectedEof,
                Some(
                    "the input ends in the middle of an expression: finish it, or remove the dangling operator",
                ),
                (5, None),
            ),
            (
                ParseError::Incomplete {
                    construct: "quote",
                    message: "unterminated quote".into(),
                    span: span.clone(),
                    closer: None,
                },
                Code::UnexpectedEof,
                None,
                (5, None),
            ),
            (
                ParseError::Incomplete {
                    construct: "squote",
                    message: "unterminated string".into(),
                    span: at(10, 0),
                    closer: Closer::new("'".into(), Some(at(5, 1))),
                },
                Code::UnexpectedEof,
                None,
                (5, Some("this `'` is never closed")),
            ),
            (
                ParseError::ExpectedChar {
                    expected: '}',
                    found: '\n',
                    span: span.clone(),
                },
                Code::ExpectedChar,
                None,
                (5, None),
            ),
            (
                ParseError::ExpectedToken {
                    expected: "value".into(),
                    found: "end of input".into(),
                    span: span.clone(),
                },
                Code::ExpectedToken,
                None,
                (5, None),
            ),
            (
                ParseError::ExtraComma { span: span.clone() },
                Code::ExpectedToken,
                Some("remove the extra `,`"),
                (5, None),
            ),
            (
                ParseError::SyntaxError {
                    message: "unexpected token".into(),
                    span: span.clone(),
                },
                Code::SyntaxError,
                None,
                (5, None),
            ),
            (
                ParseError::UnclosedInterpolation { span: at(5, 1) },
                Code::SyntaxError,
                Some("for a literal brace, write `{{` or use single quotes"),
                (5, Some("this starts an interpolation")),
            ),
        ];
        for (error, code, help, (offset, label)) in cases {
            let diagnostic = error.diagnostic();
            assert_eq!(diagnostic.code(), code, "{error:?}");
            assert_eq!(diagnostic.help(), help, "{error:?}");
            assert_eq!(diagnostic.labels().len(), 1, "{error:?}");
            assert_eq!(diagnostic.labels()[0].source.name(), "build.fsh");
            assert_eq!(diagnostic.labels()[0].range.offset(), offset, "{error:?}");
            assert_eq!(diagnostic.labels()[0].text.as_deref(), label, "{error:?}");
        }
    }

    #[test]
    fn an_unfinished_construct_offers_its_closer_at_the_end_of_the_input() {
        let source = Arc::new(SourceFile::new("build.fsh", "echo 'open\n"));
        let at = |offset, len| Span::new(Arc::clone(&source), SpanRange::new(offset, len));
        let diagnostic = ParseError::Incomplete {
            construct: "squote",
            message: "unterminated string".into(),
            span: at(11, 0),
            closer: Closer::new("'".into(), Some(at(5, 1))),
        }
        .diagnostic();
        assert_eq!(diagnostic.fixes().len(), 1, "{diagnostic:?}");
        let fix = &diagnostic.fixes()[0];
        assert_eq!(fix.description, "add `'` to close it");
        assert_eq!(fix.edits.len(), 1, "{fix:?}");
        let edit = &fix.edits[0];
        // Before the trailing newline, so the closer lands on the open line.
        assert_eq!(edit.range, SpanRange::new(10, 0));
        assert_eq!(edit.replacement, "'");
        assert_eq!(fix.apply_to(&source).as_deref(), Some("echo 'open'\n"));
    }
}
