// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX word lowering.
//!
//! Brush keeps a word as its source text, so the word is parsed again with
//! brush's own word parser. The resulting fragments keep the quoting that
//! decides field splitting, pathname expansion and tilde expansion.

use brush_parser::ast;
use brush_parser::word::{
    self, Parameter, ParameterExpr, ParameterTransformOp, SpecialParameter, SubstringMatchKind,
    TildeExpr, WordPiece, WordPieceWithSource,
};
use fshell_core::{QuoteKind, Span};
use fshell_ir::{
    CaseMode, Expr, ParamExpansion, ParamName, ParamOp, ReplaceMode, Tilde, TransformOp, Word,
    WordPart,
};

use super::{LowerError, Lowerer};

/// How a word will be used, which decides its expansion properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WordMode {
    /// A command word, argument, loop value or case subject.
    Command,
    /// An assignment value.
    Assignment,
    /// A word whose text is only quote-removed, such as a here-document
    /// delimiter.
    Literal,
    /// A case pattern or a parameter-expansion pattern.
    Pattern,
    /// A redirection path.
    Redirect,
    /// An operand of `[[ … ]]`: no splitting or globbing, but tilde expansion.
    Test,
    /// A `case` subject: no splitting or globbing, but tilde expansion.
    CaseSubject,
    /// A here-document body.
    Heredoc,
    /// An array subscript.
    Index,
    /// An arithmetic body that is only expanded at run time.
    Arithmetic,
    /// A quoted word whose result is not split or globbed.
    Quoted,
}

impl WordMode {
    fn splits(self) -> bool {
        self == Self::Command
    }

    fn globs(self) -> bool {
        self == Self::Command
    }

    fn tilde(self) -> fshell_ir::TildeMode {
        match self {
            Self::Command | Self::Redirect | Self::Test | Self::CaseSubject => {
                fshell_ir::TildeMode::Leading
            }
            Self::Assignment => fshell_ir::TildeMode::AfterColon,
            Self::Literal
            | Self::Pattern
            | Self::Heredoc
            | Self::Index
            | Self::Arithmetic
            | Self::Quoted => fshell_ir::TildeMode::None,
        }
    }
}

struct Fragments {
    parts: Vec<WordPart>,
    expansion: bool,
    wildcard: bool,
}

impl Fragments {
    fn new() -> Self {
        Self {
            parts: Vec::new(),
            expansion: false,
            wildcard: false,
        }
    }
}

#[derive(Clone, Copy)]
struct PieceContext<'a> {
    text: &'a str,
    base: Option<usize>,
    fallback: &'a Span,
    quote: QuoteKind,
    mode: WordMode,
}

impl Lowerer {
    pub(super) fn word(
        &self,
        word: &ast::Word,
        fallback: &Span,
        mode: WordMode,
    ) -> Result<Word, LowerError> {
        let span = word
            .loc
            .as_ref()
            .map_or_else(|| fallback.clone(), |loc| self.span(loc));
        let base = word.loc.as_ref().map(|loc| loc.start.index);
        self.word_text(&word.value, base, &span, mode)
    }

    pub(super) fn word_text(
        &self,
        text: &str,
        base: Option<usize>,
        fallback: &Span,
        mode: WordMode,
    ) -> Result<Word, LowerError> {
        let pieces = if mode == WordMode::Heredoc {
            word::parse_heredoc(text, &self.word_options(mode))
        } else {
            word::parse(text, &self.word_options(mode))
        }
        .map_err(|error| LowerError::syntax(error.to_string(), fallback))?;
        let quote = match mode {
            WordMode::Heredoc | WordMode::Quoted => QuoteKind::Double,
            WordMode::Command
            | WordMode::Assignment
            | WordMode::Literal
            | WordMode::Pattern
            | WordMode::Redirect
            | WordMode::Test
            | WordMode::CaseSubject
            | WordMode::Index
            | WordMode::Arithmetic => QuoteKind::Unquoted,
        };
        let fragments = self.fragments(
            &pieces,
            PieceContext {
                text,
                base,
                fallback,
                quote,
                mode,
            },
        )?;
        Ok(self.finish_word(fragments, fallback.clone(), mode))
    }

    pub(super) fn literal_word(&self, text: &str, span: &Span) -> Word {
        self.finish_word(
            Fragments {
                parts: vec![WordPart::Lit {
                    text: text.to_string(),
                    quote: QuoteKind::Unquoted,
                }],
                expansion: false,
                wildcard: false,
            },
            span.clone(),
            WordMode::Quoted,
        )
    }

    pub(super) fn word_with_expression(&self, expression: Expr, span: Span) -> Word {
        self.finish_word(
            Fragments {
                parts: vec![WordPart::Expr {
                    expr: Box::new(expression),
                    quote: QuoteKind::Unquoted,
                }],
                expansion: false,
                wildcard: false,
            },
            span,
            WordMode::Pattern,
        )
    }

    fn finish_word(&self, fragments: Fragments, span: Span, mode: WordMode) -> Word {
        let mut parts = fragments.parts;
        if parts.is_empty() {
            parts.push(WordPart::Lit {
                text: String::new(),
                quote: QuoteKind::Unquoted,
            });
        }
        Word {
            parts,
            split: if mode.splits() && fragments.expansion {
                fshell_ir::SplitMode::Ifs
            } else {
                fshell_ir::SplitMode::Never
            },
            glob: mode.globs() && (fragments.expansion || fragments.wildcard),
            tilde: mode.tilde(),
            span,
        }
    }

    fn word_options(&self, mode: WordMode) -> brush_parser::ParserOptions {
        let mut options = crate::parser::posix_parser_options();
        options.tilde_expansion_at_word_start = mode.tilde() != fshell_ir::TildeMode::None;
        options.tilde_expansion_after_colon = mode.tilde() == fshell_ir::TildeMode::AfterColon;
        options
    }

    fn fragments(
        &self,
        pieces: &[WordPieceWithSource],
        context: PieceContext<'_>,
    ) -> Result<Fragments, LowerError> {
        let mut out = Fragments::new();
        for piece in pieces {
            let span = self.piece_span(piece, context.text, context.base, context.fallback);
            self.fragment(&piece.piece, &span, context, &mut out)?;
        }
        Ok(out)
    }

    fn fragment(
        &self,
        piece: &WordPiece,
        span: &Span,
        context: PieceContext<'_>,
        out: &mut Fragments,
    ) -> Result<(), LowerError> {
        let quote = context.quote;
        match piece {
            WordPiece::Text(text) => {
                if quote == QuoteKind::Unquoted && text.contains(['*', '?', '[']) {
                    out.wildcard = true;
                }
                out.parts.push(WordPart::Lit {
                    text: text.clone(),
                    quote,
                });
            }
            WordPiece::SingleQuotedText(text) => out.parts.push(WordPart::Lit {
                text: text.clone(),
                quote: QuoteKind::Single,
            }),
            WordPiece::AnsiCQuotedText(text) => out.parts.push(WordPart::Lit {
                text: fshell_core::ansi_c::unescape(text).unwrap_or_else(|_| text.clone()),
                quote: QuoteKind::Single,
            }),
            WordPiece::EscapeSequence(sequence) => out.parts.push(WordPart::Lit {
                text: unescape(
                    sequence,
                    quote == QuoteKind::Double,
                    context.mode == WordMode::Heredoc,
                )
                .to_string(),
                quote: if quote == QuoteKind::Double {
                    QuoteKind::Double
                } else {
                    QuoteKind::Escaped
                },
            }),
            WordPiece::DoubleQuotedSequence(inner) => {
                let mut nested = self.fragments(
                    inner,
                    PieceContext {
                        quote: QuoteKind::Double,
                        mode: WordMode::Quoted,
                        ..context
                    },
                )?;
                if nested.parts.is_empty() {
                    nested.parts.push(WordPart::Lit {
                        text: String::new(),
                        quote: QuoteKind::Double,
                    });
                }
                out.parts.extend(nested.parts);
            }
            WordPiece::GettextDoubleQuotedSequence(inner) => {
                let nested = self.fragments(
                    inner,
                    PieceContext {
                        quote: QuoteKind::Double,
                        mode: WordMode::Quoted,
                        ..context
                    },
                )?;
                let mut parts = nested.parts;
                if parts.is_empty() {
                    parts.push(WordPart::Lit {
                        text: String::new(),
                        quote: QuoteKind::Double,
                    });
                }
                out.parts.push(WordPart::Translatable {
                    parts,
                    span: span.clone(),
                });
            }
            WordPiece::TildeExpansion(tilde) => out.parts.push(WordPart::Tilde(self.tilde(tilde))),
            WordPiece::ParameterExpansion(parameter) => {
                if quote == QuoteKind::Unquoted {
                    out.expansion = true;
                }
                out.parts.push(WordPart::Expr {
                    expr: Box::new(Expr::Param(Box::new(self.parameter(
                        parameter,
                        span,
                        quote,
                        context.mode,
                    )?))),
                    quote,
                });
            }
            WordPiece::CommandSubstitution(command)
            | WordPiece::BackquotedCommandSubstitution(command) => {
                if quote == QuoteKind::Unquoted {
                    out.expansion = true;
                }
                out.parts.push(WordPart::Expr {
                    expr: Box::new(Expr::Subst {
                        body: self.command_substitution(command, span)?,
                        span: span.clone(),
                    }),
                    quote,
                });
            }
            WordPiece::ArithmeticExpression(expression) => {
                if quote == QuoteKind::Unquoted {
                    out.expansion = true;
                }
                out.parts.push(WordPart::Expr {
                    expr: Box::new(Expr::Arith(
                        Box::new(self.arithmetic(expression, span)?),
                        span.clone(),
                    )),
                    quote,
                });
            }
        }
        Ok(())
    }

    fn piece_span(
        &self,
        piece: &WordPieceWithSource,
        text: &str,
        base: Option<usize>,
        fallback: &Span,
    ) -> Span {
        base.map_or_else(
            || fallback.clone(),
            |base| {
                let start = text
                    .get(..piece.start_index)
                    .map_or(piece.start_index, |prefix| prefix.chars().count());
                let end = text
                    .get(..piece.end_index)
                    .map_or(piece.end_index, |prefix| prefix.chars().count());
                self.char_span(base + start, base + end)
            },
        )
    }

    fn tilde(&self, tilde: &TildeExpr) -> Tilde {
        match tilde {
            TildeExpr::Home => Tilde::Home,
            TildeExpr::UserHome(user) => Tilde::User(user.clone()),
            TildeExpr::WorkingDir => Tilde::WorkingDir,
            TildeExpr::OldWorkingDir => Tilde::OldWorkingDir,
            TildeExpr::NthDirFromTopOfDirStack { n, plus_used } => Tilde::FromTop {
                n: *n,
                explicit_plus: *plus_used,
            },
            TildeExpr::NthDirFromBottomOfDirStack { n } => Tilde::FromBottom { n: *n },
        }
    }

    fn parameter(
        &self,
        expression: &ParameterExpr,
        span: &Span,
        quote: QuoteKind,
        mode: WordMode,
    ) -> Result<ParamExpansion, LowerError> {
        let value_mode = if quote == QuoteKind::Double {
            WordMode::Quoted
        } else {
            mode
        };
        let (name, indirect, op) = match expression {
            ParameterExpr::Parameter {
                parameter,
                indirect,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Value,
            ),
            ParameterExpr::UseDefaultValues {
                parameter,
                indirect,
                default_value,
                test_type,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Default {
                    colon: test_type == &word::ParameterTestType::UnsetOrNull,
                    value: self.parameter_word(default_value.as_deref(), span, value_mode)?,
                },
            ),
            ParameterExpr::AssignDefaultValues {
                parameter,
                indirect,
                default_value,
                test_type,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Assign {
                    colon: test_type == &word::ParameterTestType::UnsetOrNull,
                    value: self.parameter_word(default_value.as_deref(), span, value_mode)?,
                },
            ),
            ParameterExpr::IndicateErrorIfNullOrUnset {
                parameter,
                indirect,
                error_message,
                test_type,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Error {
                    colon: test_type == &word::ParameterTestType::UnsetOrNull,
                    message: error_message
                        .as_deref()
                        .map(|message| self.parameter_word(Some(message), span, value_mode))
                        .transpose()?,
                },
            ),
            ParameterExpr::UseAlternativeValue {
                parameter,
                indirect,
                alternative_value,
                test_type,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Alternative {
                    colon: test_type == &word::ParameterTestType::UnsetOrNull,
                    value: self.parameter_word(alternative_value.as_deref(), span, value_mode)?,
                },
            ),
            ParameterExpr::ParameterLength {
                parameter,
                indirect,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Length,
            ),
            ParameterExpr::RemoveSmallestPrefixPattern {
                parameter,
                indirect,
                pattern,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::RemovePrefix {
                    longest: false,
                    pattern: pattern
                        .as_deref()
                        .map(|pattern| self.pattern_word(pattern, span))
                        .transpose()?,
                },
            ),
            ParameterExpr::RemoveLargestPrefixPattern {
                parameter,
                indirect,
                pattern,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::RemovePrefix {
                    longest: true,
                    pattern: pattern
                        .as_deref()
                        .map(|pattern| self.pattern_word(pattern, span))
                        .transpose()?,
                },
            ),
            ParameterExpr::RemoveSmallestSuffixPattern {
                parameter,
                indirect,
                pattern,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::RemoveSuffix {
                    longest: false,
                    pattern: pattern
                        .as_deref()
                        .map(|pattern| self.pattern_word(pattern, span))
                        .transpose()?,
                },
            ),
            ParameterExpr::RemoveLargestSuffixPattern {
                parameter,
                indirect,
                pattern,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::RemoveSuffix {
                    longest: true,
                    pattern: pattern
                        .as_deref()
                        .map(|pattern| self.pattern_word(pattern, span))
                        .transpose()?,
                },
            ),
            ParameterExpr::Substring {
                parameter,
                indirect,
                offset,
                length,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Substring {
                    offset: Box::new(self.arithmetic(offset, span)?),
                    length: length
                        .as_ref()
                        .map(|length| self.arithmetic(length, span))
                        .transpose()?
                        .map(Box::new),
                },
            ),
            ParameterExpr::UppercaseFirstChar {
                parameter,
                indirect,
                pattern,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Case {
                    mode: CaseMode::Upper,
                    all: false,
                    pattern: pattern
                        .as_deref()
                        .map(|pattern| self.pattern_word(pattern, span))
                        .transpose()?,
                },
            ),
            ParameterExpr::UppercasePattern {
                parameter,
                indirect,
                pattern,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Case {
                    mode: CaseMode::Upper,
                    all: true,
                    pattern: pattern
                        .as_deref()
                        .map(|pattern| self.pattern_word(pattern, span))
                        .transpose()?,
                },
            ),
            ParameterExpr::LowercaseFirstChar {
                parameter,
                indirect,
                pattern,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Case {
                    mode: CaseMode::Lower,
                    all: false,
                    pattern: pattern
                        .as_deref()
                        .map(|pattern| self.pattern_word(pattern, span))
                        .transpose()?,
                },
            ),
            ParameterExpr::LowercasePattern {
                parameter,
                indirect,
                pattern,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Case {
                    mode: CaseMode::Lower,
                    all: true,
                    pattern: pattern
                        .as_deref()
                        .map(|pattern| self.pattern_word(pattern, span))
                        .transpose()?,
                },
            ),
            ParameterExpr::ReplaceSubstring {
                parameter,
                indirect,
                pattern,
                replacement,
                match_kind,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Replace {
                    pattern: self.pattern_word(pattern, span)?,
                    replacement: replacement
                        .as_deref()
                        .map(|replacement| self.parameter_word(Some(replacement), span, value_mode))
                        .transpose()?,
                    mode: match match_kind {
                        SubstringMatchKind::Prefix => ReplaceMode::Prefix,
                        SubstringMatchKind::Suffix => ReplaceMode::Suffix,
                        SubstringMatchKind::FirstOccurrence => ReplaceMode::First,
                        SubstringMatchKind::Anywhere => ReplaceMode::All,
                    },
                },
            ),
            ParameterExpr::Transform {
                parameter,
                indirect,
                op,
            } => (
                self.parameter_name(parameter, span)?,
                *indirect,
                ParamOp::Transform(self.transform(op)),
            ),
            ParameterExpr::VariableNames {
                prefix,
                concatenate,
            } => (
                ParamName::NamesWithPrefix {
                    prefix: prefix.clone(),
                    join: *concatenate,
                },
                false,
                ParamOp::Value,
            ),
            ParameterExpr::MemberKeys {
                variable_name,
                concatenate,
            } => (
                ParamName::Keys {
                    name: variable_name.clone(),
                    join: *concatenate,
                },
                false,
                ParamOp::Value,
            ),
        };
        Ok(ParamExpansion {
            name,
            indirect,
            op,
            span: span.clone(),
        })
    }

    fn parameter_name(&self, parameter: &Parameter, span: &Span) -> Result<ParamName, LowerError> {
        Ok(match parameter {
            Parameter::Positional(index) => ParamName::Positional(*index),
            Parameter::Special(special) => match special {
                SpecialParameter::AllPositionalParameters { concatenate } => {
                    ParamName::AllPositional { join: *concatenate }
                }
                SpecialParameter::PositionalParameterCount => ParamName::PositionalCount,
                SpecialParameter::LastExitStatus => ParamName::Status,
                SpecialParameter::CurrentOptionFlags => ParamName::OptionFlags,
                SpecialParameter::ProcessId => ParamName::ProcessId,
                SpecialParameter::LastBackgroundProcessId => ParamName::LastBackground,
                SpecialParameter::ShellName => ParamName::ShellName,
            },
            Parameter::Named(name) => ParamName::Variable(name.clone()),
            Parameter::NamedWithIndex { name, index } => ParamName::Element {
                name: name.clone(),
                index: self.word_text(index, None, span, WordMode::Index)?,
            },
            Parameter::NamedWithAllIndices { name, concatenate } => ParamName::Elements {
                name: name.clone(),
                join: *concatenate,
            },
        })
    }

    fn transform(&self, transform: &ParameterTransformOp) -> TransformOp {
        match transform {
            ParameterTransformOp::CapitalizeInitial => TransformOp::CapitalizeInitial,
            ParameterTransformOp::ExpandEscapeSequences => TransformOp::ExpandEscapeSequences,
            ParameterTransformOp::PossiblyQuoteWithArraysExpanded { separate_words } => {
                TransformOp::QuoteWithArraysExpanded {
                    separate_words: *separate_words,
                }
            }
            ParameterTransformOp::PromptExpand => TransformOp::PromptExpand,
            ParameterTransformOp::Quoted => TransformOp::Quoted,
            ParameterTransformOp::ToAssignmentLogic => TransformOp::ToAssignmentLogic,
            ParameterTransformOp::ToAttributeFlags => TransformOp::ToAttributeFlags,
            ParameterTransformOp::ToLowerCase => TransformOp::ToLowerCase,
            ParameterTransformOp::ToUpperCase => TransformOp::ToUpperCase,
        }
    }

    fn parameter_word(
        &self,
        text: Option<&str>,
        span: &Span,
        mode: WordMode,
    ) -> Result<Word, LowerError> {
        self.word_text(text.unwrap_or_default(), None, span, mode)
    }

    fn pattern_word(&self, text: &str, span: &Span) -> Result<Word, LowerError> {
        self.word_text(text, None, span, WordMode::Pattern)
    }
}

fn unescape(sequence: &str, quoted: bool, heredoc: bool) -> &str {
    let escaped = sequence.strip_prefix('\\').unwrap_or(sequence);
    let special: &[char] = if heredoc {
        &['$', '`', '\\', '\n']
    } else {
        &['$', '`', '"', '\\', '\n']
    };
    if quoted && !escaped.starts_with(special) {
        sequence
    } else if escaped == "\n" {
        ""
    } else {
        escaped
    }
}

/// Reject a here-document expansion that never closes.
///
/// Brush's here-document word parser treats an unmatched `$(` or backquote as
/// literal text, unlike bash, which reports a bad substitution at run time.
/// Lowering reports it now because the IR has no literal text that would
/// later fail the same way.
pub(super) fn validate_here_document_expansions(text: &str) -> Result<(), String> {
    let characters: Vec<char> = text.chars().collect();
    let mut at = 0;
    while at < characters.len() {
        match characters[at] {
            '\\' => at += 2,
            '`' => {
                at += 1;
                let mut closed = false;
                while at < characters.len() {
                    match characters[at] {
                        '\\' => at += 2,
                        '`' => {
                            at += 1;
                            closed = true;
                            break;
                        }
                        _ => at += 1,
                    }
                }
                if !closed {
                    return Err("unterminated command substitution".to_string());
                }
            }
            '$' if characters.get(at + 1) == Some(&'(') => {
                match closing_parenthesis(&characters, at + 2) {
                    Some(end) => at = end,
                    None => {
                        return Err("unterminated command substitution".to_string());
                    }
                }
            }
            _ => at += 1,
        }
    }
    Ok(())
}

fn closing_parenthesis(characters: &[char], mut at: usize) -> Option<usize> {
    let mut depth = 1;
    let mut quote = None;
    while at < characters.len() {
        let character = characters[at];
        if quote == Some('\'') {
            if character == '\'' {
                quote = None;
            }
            at += 1;
            continue;
        }
        if quote == Some('"') {
            match character {
                '\\' => at += 2,
                '"' => {
                    quote = None;
                    at += 1;
                }
                _ => at += 1,
            }
            continue;
        }
        match character {
            '\\' => at += 2,
            '\'' => {
                quote = Some('\'');
                at += 1;
            }
            '"' => {
                quote = Some('"');
                at += 1;
            }
            '`' => {
                at += 1;
                loop {
                    match characters.get(at) {
                        Some('\\') => at += 2,
                        Some('`') => {
                            at += 1;
                            break;
                        }
                        Some(_) => at += 1,
                        None => return None,
                    }
                }
            }
            '$' if characters.get(at + 1) == Some(&'(') => {
                depth += 1;
                at += 2;
            }
            '(' => {
                depth += 1;
                at += 1;
            }
            ')' => {
                depth -= 1;
                at += 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => at += 1,
        }
    }
    None
}
