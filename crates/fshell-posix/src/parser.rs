// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use brush_parser::{Parser, ParserOptions, ast};

/// Parsed POSIX shell script.
#[derive(Debug)]
pub struct ParsedScript {
    pub program: ast::Program,
    /// The text `program` was parsed from, which alias substitution reads
    /// again. Empty for a program that was read elsewhere, as a child shell's.
    pub source: String,
}

/// Strip a leading `#!` shebang line, which is not part of the grammar.
pub(crate) fn strip_shebang(source: &str) -> &str {
    if let Some(first_nl) = source.find('\n') {
        if source[..first_nl].starts_with("#!") {
            &source[first_nl + 1..]
        } else {
            source
        }
    } else if source.starts_with("#!") {
        ""
    } else {
        source
    }
}

pub(crate) fn posix_parser_options() -> ParserOptions {
    ParserOptions {
        enable_extended_globbing: false,
        posix_mode: true,
        sh_mode: false,
        tilde_expansion_at_word_start: true,
        tilde_expansion_after_colon: true,
        ..Default::default()
    }
}

/// How a POSIX shell source fragment parses.
///
/// `Incomplete` is the signal used to keep an interactive buffer in
/// continuation mode: the fragment is valid so far but the parser ran out of
/// input (unbalanced compound command, unterminated quote/heredoc, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PosixSyntax {
    /// Parsed cleanly; the fragment is a complete script.
    Complete,
    /// Valid prefix that needs more input.
    Incomplete,
    /// A definite syntax error that more input cannot fix.
    Invalid,
}

/// A tokenizer error that more input can resolve (unterminated construct).
fn tokenizer_error_is_incomplete(error: &brush_parser::TokenizerError) -> bool {
    use brush_parser::TokenizerError as E;
    matches!(
        error,
        E::UnterminatedEscapeSequence
            | E::UnterminatedSingleQuote(_)
            | E::UnterminatedAnsiCQuote(_)
            | E::UnterminatedDoubleQuote(_)
            | E::UnterminatedBackquote(_)
            | E::UnterminatedExtendedGlob(_)
            | E::UnterminatedVariable
            | E::UnterminatedCommandSubstitution
            | E::UnterminatedExpansion
            | E::MissingHereTagForDocumentBody
            | E::MissingHereTag(_)
            | E::UnterminatedHereDocuments(_, _)
    )
}

/// Classify POSIX shell source without executing it.
///
/// This is the POSIX counterpart to `fshell_core::validate_input`: the engine's
/// unified front-end consults it to decide whether to fall back to the POSIX
/// engine and whether an interactive buffer is complete.
pub fn classify_posix(source: &str) -> PosixSyntax {
    let script = strip_shebang(source);
    let opts = posix_parser_options();
    let reader = std::io::BufReader::new(script.as_bytes());
    let mut parser = Parser::new(reader, &opts);
    match parser.parse_program() {
        Ok(_) => PosixSyntax::Complete,
        Err(brush_parser::ParseError::ParsingAtEndOfInput) => PosixSyntax::Incomplete,
        Err(brush_parser::ParseError::Tokenizing { inner, .. }) => {
            // An unterminated construct is a continuation; anything else is a
            // real error that more input cannot fix.
            if tokenizer_error_is_incomplete(&inner) {
                PosixSyntax::Incomplete
            } else {
                PosixSyntax::Invalid
            }
        }
        Err(brush_parser::ParseError::ParsingNear(_)) => PosixSyntax::Invalid,
    }
}

/// Parse POSIX shell source into a brush-parser AST.
///
/// Uses POSIX-mode tokenization and parsing (no bash extensions beyond
/// what POSIX.1-2024 requires). Shebang lines are stripped.
pub fn parse_posix_script(source: &str) -> Result<ParsedScript, fshell_engine::EngineError> {
    parse_posix_script_named(source, "<posix>")
}

/// Parse POSIX shell source whose origin is known, so a syntax error points
/// at the file the person is editing.
pub fn parse_posix_script_named(
    source: &str,
    name: &str,
) -> Result<ParsedScript, fshell_engine::EngineError> {
    parse_posix_source(std::sync::Arc::new(fshell_core::span::SourceFile::new(
        name,
        source.to_string(),
    )))
}

/// Parse a named POSIX source. A syntax error is labelled in that source.
pub fn parse_posix_source(
    file: std::sync::Arc<fshell_core::span::SourceFile>,
) -> Result<ParsedScript, fshell_engine::EngineError> {
    let source = file.source_text();
    let script = strip_shebang(source);
    let skipped = source.len() - script.len();
    let opts = posix_parser_options();

    let reader = std::io::BufReader::new(script.as_bytes());
    let mut parser = Parser::new(reader, &opts);
    let program = parser
        .parse_program()
        .map_err(|error| syntax_error(source, script, &file, skipped, &error))?;

    Ok(ParsedScript {
        program,
        source: script.to_string(),
    })
}

/// The engine error for a parse failure, labelled in `file` and, where the
/// parser knows where the trouble started, at that token.
fn syntax_error(
    source: &str,
    script: &str,
    file: &std::sync::Arc<fshell_core::span::SourceFile>,
    skipped: usize,
    error: &brush_parser::ParseError,
) -> fshell_engine::EngineError {
    let with_token = |offset: usize| (offset, token_at(source, offset).len());
    let (offset, length, message) = match error {
        brush_parser::ParseError::ParsingNear(position) => {
            // The parser reports where it stopped, which is not always the
            // token that was unexpected, so the message does not name one.
            let (offset, length) = with_token(byte_offset(script, position.index) + skipped);
            (offset, length, "syntax error".to_string())
        }
        brush_parser::ParseError::Tokenizing { inner, position } => {
            let (message, opened) = tokenizer_message(inner);
            let (offset, length) = with_token(
                opened
                    .or(position.as_ref())
                    .map_or(source.len(), |at| byte_offset(script, at.index) + skipped),
            );
            (offset, length, message)
        }
        brush_parser::ParseError::ParsingAtEndOfInput => match open_compound(script) {
            Some((open, at)) => {
                let offset = byte_offset(script, at.start.index) + skipped;
                let end = byte_offset(script, at.end.index) + skipped;
                (offset, end.saturating_sub(offset), open.message())
            }
            None => (
                source.len(),
                0,
                "syntax error: unexpected end of file".to_string(),
            ),
        },
    };
    fshell_engine::EngineError::PosixSyntax {
        message,
        span: Some(fshell_core::span::Span::new(
            std::sync::Arc::clone(file),
            fshell_core::span::SpanRange::new(offset, length),
        )),
    }
}

/// The error for a POSIX prefix that stops before a compound command closes,
/// naming the keyword the input is missing.
///
/// Only compound commands are reported: for a quote, a substitution or a
/// subshell the construct was never entered, and the native parser's own
/// message names the closer precisely. `None` when the prefix leaves no
/// compound command open.
pub(crate) fn open_compound_error(
    file: &std::sync::Arc<fshell_core::span::SourceFile>,
) -> Option<fshell_engine::EngineError> {
    let source = file.source_text();
    let script = strip_shebang(source);
    let skipped = source.len() - script.len();
    let (open, at) = open_compound(script)?;
    let offset = byte_offset(script, at.start.index) + skipped;
    let end = byte_offset(script, at.end.index) + skipped;
    Some(fshell_engine::EngineError::PosixSyntax {
        message: open.message(),
        span: Some(fshell_core::span::Span::new(
            std::sync::Arc::clone(file),
            fshell_core::span::SpanRange::new(offset, end.saturating_sub(offset)),
        )),
    })
}

/// A POSIX compound command that the end of the input left open.
enum OpenCompound {
    If,
    Loop(&'static str),
    /// `pattern` is true between the `in` that starts the case's arms and the
    /// `)` that ends the current one, where words are patterns, not commands.
    Case {
        pattern: bool,
    },
}

impl OpenCompound {
    /// What the diagnostic says the input is missing.
    fn message(&self) -> String {
        match self {
            Self::If => "unexpected end of input, the `if` statement is not closed; expected `fi`"
                .to_string(),
            Self::Loop(keyword) => format!(
                "unexpected end of input, the `{keyword}` loop is not closed; expected `done`"
            ),
            Self::Case { .. } => {
                "unexpected end of input, the `case` statement is not closed; expected `esac`"
                    .to_string()
            }
        }
    }
}

/// The innermost compound command the tokens leave open, with its opener.
///
/// brush reports only that parsing reached the end of the input; which keyword
/// is missing takes reading the token stream as a shell reads it. Reserved
/// words count only in command position, and a `case` arm's pattern is not
/// command position until its `)`.
fn open_compound(script: &str) -> Option<(OpenCompound, brush_parser::SourceSpan)> {
    let options = posix_parser_options();
    let tokens =
        brush_parser::tokenize_str_with_options(script, &options.tokenizer_options()).ok()?;
    let mut open: Vec<(OpenCompound, brush_parser::SourceSpan)> = Vec::new();
    let mut command_position = true;
    for token in &tokens {
        command_position = match token {
            brush_parser::Token::Operator(operator, _) => match operator.as_str() {
                // In a case arm a `(` is part of the pattern, not a subshell.
                "(" => !matches!(open.last(), Some((OpenCompound::Case { pattern: true }, _))),
                ")" => match open.last_mut() {
                    Some((OpenCompound::Case { pattern }, _)) if *pattern => {
                        *pattern = false;
                        true
                    }
                    _ => false,
                },
                ";" | "&" | "&&" | "||" | "|" | "\n" => true,
                ";;" | ";&" | ";;&" => {
                    if let Some((OpenCompound::Case { pattern }, _)) = open.last_mut() {
                        *pattern = true;
                    }
                    false
                }
                _ => false,
            },
            brush_parser::Token::Word(word, _) if word == "in" => {
                if let Some((OpenCompound::Case { pattern }, _)) = open.last_mut() {
                    *pattern = true;
                }
                false
            }
            brush_parser::Token::Word(word, span) if command_position => match word.as_str() {
                "if" => {
                    open.push((OpenCompound::If, span.clone()));
                    true
                }
                // `for` is followed by its variable name, never a reserved
                // word; a `while`/`until` condition is a command list.
                "for" => {
                    open.push((OpenCompound::Loop("for"), span.clone()));
                    false
                }
                "while" => {
                    open.push((OpenCompound::Loop("while"), span.clone()));
                    true
                }
                "until" => {
                    open.push((OpenCompound::Loop("until"), span.clone()));
                    true
                }
                "case" => {
                    open.push((OpenCompound::Case { pattern: false }, span.clone()));
                    false
                }
                "then" | "elif" | "else" | "do" | "{" => true,
                "fi" => {
                    close(&mut open, |open| matches!(open, OpenCompound::If));
                    false
                }
                "done" => {
                    close(&mut open, |open| matches!(open, OpenCompound::Loop(_)));
                    false
                }
                // `case x in esac` has no arms, so `esac` may end the case
                // where a pattern would start.
                "esac" => {
                    close(&mut open, |open| matches!(open, OpenCompound::Case { .. }));
                    false
                }
                _ => false,
            },
            brush_parser::Token::Word(_, _) => false,
        };
    }
    open.pop()
}

/// Drop the innermost open compound when it is the one `closes` names.
fn close(
    open: &mut Vec<(OpenCompound, brush_parser::SourceSpan)>,
    closes: impl Fn(&OpenCompound) -> bool,
) {
    if open.last().is_some_and(|(compound, _)| closes(compound)) {
        open.pop();
    }
}

/// What a tokenizer error says, in a POSIX shell's words, and where the
/// unfinished construct was opened. The tokenizer's own text carries a
/// position, which the label already gives.
fn tokenizer_message(
    error: &brush_parser::TokenizerError,
) -> (String, Option<&brush_parser::SourcePosition>) {
    use brush_parser::TokenizerError as T;
    let unmatched =
        |quote: &str| format!("unexpected end of file while looking for matching `{quote}'");
    match error {
        T::UnterminatedSingleQuote(at) | T::UnterminatedAnsiCQuote(at) => {
            (unmatched("'"), Some(at))
        }
        T::UnterminatedDoubleQuote(at) => (unmatched("\""), Some(at)),
        T::UnterminatedBackquote(at) => (unmatched("`"), Some(at)),
        T::UnterminatedExtendedGlob(at) => (unmatched(")"), Some(at)),
        T::UnterminatedHereDocuments(tags, _) => (
            format!("here-document delimited by end of file (wanted `{tags}')"),
            None,
        ),
        other => (format!("syntax error: {other}"), None),
    }
}

/// The token the parser stopped at, which a syntax error's label covers: an
/// operator, or a run of word characters. Empty at the end of the source.
fn token_at(source: &str, offset: usize) -> &str {
    let rest = &source[offset..];
    let Some(first) = rest.chars().next() else {
        return "";
    };
    let operator = |c: char| matches!(c, '|' | '&' | ';' | '(' | ')' | '<' | '>');
    if first == '\n' {
        return &rest[..1];
    }
    let end = if operator(first) {
        let doubled = ["&&", "||", ";;", "<<", ">>", "<&", ">&", "<>", ">|"];
        doubled
            .iter()
            .find(|pair| rest.starts_with(*pair))
            .map_or(first.len_utf8(), |pair| pair.len())
    } else {
        rest.find(|c: char| c.is_whitespace() || operator(c))
            .unwrap_or(rest.len())
    };
    &rest[..end]
}

/// The byte offset of a 0-based character index in `text`.
fn byte_offset(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(offset, _)| offset)
}

/// Detect a POSIX-like shebang.
pub fn is_posix_shebang(source: &str) -> bool {
    let first_line = source.lines().next().unwrap_or("");
    if let Some(rest) = first_line.strip_prefix("#!") {
        let token = rest.split_whitespace().next().unwrap_or("");
        let name = std::path::Path::new(token)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        matches!(name, "sh" | "bash" | "dash" | "ksh" | "zsh")
            || rest.contains("/env sh")
            || rest.contains("/env bash")
    } else {
        false
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;

    #[test]
    fn a_syntax_error_label_covers_the_token_where_parsing_stopped() {
        assert_eq!(token_at("if ) then", 3), ")");
        assert_eq!(token_at("a && b", 2), "&&");
        assert_eq!(token_at("echo then fi", 5), "then");
        assert_eq!(token_at("x\n", 1), "\n");
        assert_eq!(token_at("x", 1), "");
    }

    #[test]
    fn test_parse_simple_command() {
        let ps = parse_posix_script("echo hello").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_parse_shebang_stripped() {
        let ps = parse_posix_script("#!/bin/sh\necho hi").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
        assert!(!ps.source.starts_with("#!"));
    }

    #[test]
    fn test_parse_if_else() {
        let ps = parse_posix_script("if true; then echo hi; fi").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_parse_for_loop() {
        let ps = parse_posix_script("for i in 1 2 3; do echo $i; done").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_parse_while_loop() {
        let ps = parse_posix_script("while true; do echo hi; done").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_parse_case() {
        let ps = parse_posix_script("case $x in a) echo a;; b) echo b;; esac").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_parse_pipeline() {
        let ps = parse_posix_script("echo hi | cat").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_parse_and_or() {
        let ps = parse_posix_script("true && echo ok || echo fail").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_parse_subshell() {
        let ps = parse_posix_script("(echo hi)").unwrap();
        assert!(!ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_shebang_detection() {
        assert!(is_posix_shebang("#!/bin/sh\necho hi"));
        assert!(is_posix_shebang("#!/bin/bash\necho hi"));
        assert!(is_posix_shebang("#!/usr/bin/env bash\necho hi"));
        assert!(!is_posix_shebang("#!/usr/bin/env fsh\necho hi"));
        assert!(!is_posix_shebang("echo hi"));
    }

    #[test]
    fn test_classify_posix() {
        assert_eq!(classify_posix("echo hello"), PosixSyntax::Complete);
        assert_eq!(classify_posix(""), PosixSyntax::Complete);
        assert_eq!(
            classify_posix("for f in a b; do echo $f; done"),
            PosixSyntax::Complete
        );
        assert_eq!(classify_posix("(echo a); (echo b)"), PosixSyntax::Complete);

        // Unbalanced / unterminated constructs request continuation.
        assert_eq!(
            classify_posix("for f in a b; do echo $f"),
            PosixSyntax::Incomplete
        );
        assert_eq!(classify_posix("(echo a"), PosixSyntax::Incomplete);
        assert_eq!(
            classify_posix("echo \"unterminated"),
            PosixSyntax::Incomplete
        );
        assert_eq!(
            classify_posix("if true; then echo hi"),
            PosixSyntax::Incomplete
        );
        assert_eq!(classify_posix("echo 'open"), PosixSyntax::Incomplete);

        // Definite errors.
        assert_eq!(classify_posix(";;;"), PosixSyntax::Invalid);
        assert_eq!(classify_posix("case"), PosixSyntax::Incomplete);
    }

    #[test]
    fn test_parse_empty() {
        let ps = parse_posix_script("").unwrap();
        assert!(ps.program.complete_commands.is_empty());
    }

    #[test]
    fn test_parse_comments_only() {
        let ps = parse_posix_script("# just a comment\n# another").unwrap();
        assert!(ps.program.complete_commands.is_empty());
    }
}
