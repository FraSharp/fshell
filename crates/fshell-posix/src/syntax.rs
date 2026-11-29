// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The roles of the words in POSIX shell source, as the POSIX parser read it.
//!
//! The parser turns every word it does not consume as grammar into an AST
//! word with a location. A word token that no AST word covers was therefore
//! read as a reserved word, wherever it stands, so the keywords come from
//! the grammar rather than from a list of their spellings. The one exception
//! is the name a `for` loop binds, which the AST keeps without a location.

use crate::parser::{PosixSyntax, classify_posix, parse_posix_source, posix_parser_options};
use brush_parser::ast;
use brush_parser::{SourceSpan, Token};
use fshell_core::span::{SourceFile, SpanRange};
use fshell_core::syntax::{SyntaxClass, SyntaxSpan};
use std::sync::Arc;

/// Analyse `file` as POSIX shell source.
pub fn analyse(file: Arc<SourceFile>) -> fshell_engine::PosixAnalysis {
    let source = file.source_text();
    let syntax = match classify_posix(source) {
        PosixSyntax::Complete => fshell_engine::PosixSyntax::Complete,
        PosixSyntax::Incomplete => fshell_engine::PosixSyntax::Incomplete,
        PosixSyntax::Invalid => fshell_engine::PosixSyntax::Invalid,
    };
    let (words, error) = match syntax {
        fshell_engine::PosixSyntax::Complete => (words(source), None),
        // More input may still complete the prefix, so it is not an error
        // yet; the construct left open is reported when it can be named.
        fshell_engine::PosixSyntax::Incomplete => (
            Vec::new(),
            crate::parser::open_compound_error(&file).map(|error| error.diagnostic()),
        ),
        fshell_engine::PosixSyntax::Invalid => (
            Vec::new(),
            parse_posix_source(file)
                .err()
                .map(|error| error.diagnostic()),
        ),
    };
    fshell_engine::PosixAnalysis {
        syntax,
        words,
        error,
    }
}

/// The classified words of source that parses.
fn words(source: &str) -> Vec<SyntaxSpan> {
    let script = crate::parser::strip_shebang(source);
    let skipped = source.len() - script.len();
    let options = posix_parser_options();
    let Ok(tokens) = brush_parser::tokenize_str_with_options(script, &options.tokenizer_options())
    else {
        return Vec::new();
    };
    let Ok(program) = brush_parser::parse_tokens(&tokens, &options) else {
        return Vec::new();
    };
    let mut walk = Walk::default();
    for command in &program.complete_commands {
        walk.list(command);
    }

    let offsets = CharOffsets::new(script, skipped);
    let mut spans: Vec<SyntaxSpan> = walk
        .commands
        .iter()
        .map(|span| SyntaxSpan::new(offsets.range(span), SyntaxClass::Command))
        .collect();
    let mut previous_keyword: Option<&str> = None;
    for token in &tokens {
        let Token::Word(text, span) = token else {
            previous_keyword = None;
            continue;
        };
        let covered = walk
            .covered
            .iter()
            .chain(&walk.commands)
            .any(|word| overlaps(word, span));
        if covered || previous_keyword == Some("for") {
            previous_keyword = None;
            continue;
        }
        spans.push(SyntaxSpan::new(offsets.range(span), SyntaxClass::Keyword));
        previous_keyword = Some(text);
    }
    spans.sort_by_key(|span| span.range.offset());
    spans
}

fn overlaps(a: &SourceSpan, b: &SourceSpan) -> bool {
    a.start.index < b.end.index && b.start.index < a.end.index
}

/// Character indices of the tokenized script to byte offsets of the source.
struct CharOffsets {
    bytes: Vec<usize>,
}

impl CharOffsets {
    fn new(script: &str, skipped: usize) -> Self {
        let mut bytes: Vec<usize> = script
            .char_indices()
            .map(|(offset, _)| offset + skipped)
            .collect();
        bytes.push(script.len() + skipped);
        Self { bytes }
    }

    fn at(&self, index: usize) -> usize {
        self.bytes
            .get(index)
            .or(self.bytes.last())
            .copied()
            .unwrap_or_default()
    }

    fn range(&self, span: &SourceSpan) -> SpanRange {
        let start = self.at(span.start.index);
        let end = self.at(span.end.index).max(start);
        SpanRange::new(start, end - start)
    }
}

/// The locations of the command names and of every other AST word.
#[derive(Default)]
struct Walk {
    commands: Vec<SourceSpan>,
    covered: Vec<SourceSpan>,
}

impl Walk {
    fn cover(&mut self, loc: Option<&SourceSpan>) {
        if let Some(loc) = loc {
            self.covered.push(loc.clone());
        }
    }

    fn word(&mut self, word: &ast::Word) {
        self.cover(word.loc.as_ref());
    }

    fn list(&mut self, list: &ast::CompoundList) {
        for item in &list.0 {
            let and_or = &item.0;
            self.pipeline(&and_or.first);
            for next in &and_or.additional {
                match next {
                    ast::AndOr::And(pipeline) | ast::AndOr::Or(pipeline) => self.pipeline(pipeline),
                }
            }
        }
    }

    fn pipeline(&mut self, pipeline: &ast::Pipeline) {
        for command in &pipeline.seq {
            self.command(command);
        }
    }

    fn command(&mut self, command: &ast::Command) {
        match command {
            ast::Command::Simple(simple) => self.simple(simple),
            ast::Command::Compound(compound, redirects) => {
                self.compound(compound);
                self.redirects(redirects.as_ref());
            }
            ast::Command::Function(function) => {
                self.word(&function.fname);
                self.compound(&function.body.0);
                self.redirects(function.body.1.as_ref());
            }
            ast::Command::ExtendedTest(test, redirects) => {
                self.cover(Some(&test.loc));
                self.redirects(redirects.as_ref());
            }
        }
    }

    fn compound(&mut self, compound: &ast::CompoundCommand) {
        match compound {
            ast::CompoundCommand::Arithmetic(arithmetic) => self.cover(Some(&arithmetic.loc)),
            ast::CompoundCommand::ArithmeticForClause(clause) => self.list(&clause.body.list),
            ast::CompoundCommand::BraceGroup(group) => self.list(&group.list),
            ast::CompoundCommand::Subshell(subshell) => self.list(&subshell.list),
            ast::CompoundCommand::ForClause(clause) => {
                for value in clause.values.iter().flatten() {
                    self.word(value);
                }
                self.list(&clause.body.list);
            }
            ast::CompoundCommand::CaseClause(clause) => {
                self.word(&clause.value);
                for case in &clause.cases {
                    for pattern in &case.patterns {
                        self.word(pattern);
                    }
                    if let Some(body) = &case.cmd {
                        self.list(body);
                    }
                }
            }
            ast::CompoundCommand::IfClause(clause) => {
                self.list(&clause.condition);
                self.list(&clause.then);
                for branch in clause.elses.iter().flatten() {
                    if let Some(condition) = &branch.condition {
                        self.list(condition);
                    }
                    self.list(&branch.body);
                }
            }
            ast::CompoundCommand::WhileClause(clause)
            | ast::CompoundCommand::UntilClause(clause) => {
                self.list(&clause.0);
                self.list(&clause.1.list);
            }
            ast::CompoundCommand::Coprocess(coprocess) => {
                if let Some(name) = &coprocess.name {
                    self.word(name);
                }
                self.command(&coprocess.body);
            }
        }
    }

    fn simple(&mut self, simple: &ast::SimpleCommand) {
        for item in simple.prefix.iter().flat_map(|prefix| &prefix.0) {
            self.item(item);
        }
        if let Some(name) = &simple.word_or_name
            && let Some(loc) = &name.loc
        {
            self.commands.push(loc.clone());
        }
        for item in simple.suffix.iter().flat_map(|suffix| &suffix.0) {
            self.item(item);
        }
    }

    fn item(&mut self, item: &ast::CommandPrefixOrSuffixItem) {
        match item {
            ast::CommandPrefixOrSuffixItem::IoRedirect(redirect) => self.redirect(redirect),
            ast::CommandPrefixOrSuffixItem::Word(word) => self.word(word),
            ast::CommandPrefixOrSuffixItem::AssignmentWord(assignment, word) => {
                self.cover(Some(&assignment.loc));
                self.word(word);
            }
            ast::CommandPrefixOrSuffixItem::ProcessSubstitution(_, subshell) => {
                self.list(&subshell.list)
            }
        }
    }

    fn redirects(&mut self, redirects: Option<&ast::RedirectList>) {
        for redirect in redirects.iter().flat_map(|list| &list.0) {
            self.redirect(redirect);
        }
    }

    fn redirect(&mut self, redirect: &ast::IoRedirect) {
        match redirect {
            ast::IoRedirect::File(_, _, target) => match target {
                ast::IoFileRedirectTarget::Filename(word)
                | ast::IoFileRedirectTarget::Duplicate(word) => self.word(word),
                ast::IoFileRedirectTarget::ProcessSubstitution(_, subshell) => {
                    self.list(&subshell.list)
                }
                ast::IoFileRedirectTarget::Fd(_) => {}
            },
            ast::IoRedirect::HereDocument(_, here) => {
                self.word(&here.here_end);
                self.word(&here.doc);
            }
            ast::IoRedirect::HereString(_, word) | ast::IoRedirect::OutputAndError(word, _) => {
                self.word(word)
            }
        }
    }
}
