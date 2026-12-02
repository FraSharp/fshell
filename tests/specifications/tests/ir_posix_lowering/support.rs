// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Fixtures shared by the POSIX lowering specifications.

use std::sync::Arc;

use fshell_core::{SourceFile, Span, SpanRange};
use fshell_ir::{Program, Stmt, TildeMode, Word, WordPart};
use fshell_posix::lower::LowerError;

#[derive(Debug)]
pub(super) struct Lowered {
    pub(super) program: Program,
}

impl Lowered {
    pub(super) fn new(source: &str) -> Self {
        Self::try_new(source).expect("the specification source lowers")
    }

    pub(super) fn try_new(source: &str) -> Result<Self, LowerError> {
        let source_file = Arc::new(SourceFile::eval(source.to_string()));
        let parsed =
            fshell_posix::parse_posix_script(source).expect("the specification source parses");
        Ok(Self {
            program: fshell_posix::lower::program(&parsed.program, source_file)?,
        })
    }

    pub(super) fn statement(&self) -> &Stmt {
        let [statement] = self.program.items.as_slice() else {
            unreachable!(
                "the specification source lowers to one statement: {:?}",
                self.program.items
            );
        };
        statement
    }

    pub(super) fn word_at(&self, text: &str, quote: fshell_core::QuoteKind, span: Span) -> Word {
        let mut word = Word::new(
            vec![WordPart::Lit {
                text: text.to_string(),
                quote,
            }],
            span,
        )
        .expect("a literal word has a fragment and a span");
        word.tilde = TildeMode::Leading;
        word
    }

    pub(super) fn word(&self, text: &str) -> Word {
        self.word_at(text, fshell_core::QuoteKind::Unquoted, self.span(text))
    }
    pub(super) fn span(&self, text: &str) -> Span {
        let offset = self
            .program
            .source
            .source_text()
            .find(text)
            .expect("the span text occurs in the source");
        Span::new(
            self.program.source.clone(),
            SpanRange::new(offset, text.len()),
        )
    }
}

pub(super) fn lower_error(source: &str) -> LowerError {
    Lowered::try_new(source).expect_err("the specification source does not lower")
}

pub(super) fn span_of(source: &str, text: &str) -> Span {
    let source_file = Arc::new(SourceFile::eval(source.to_string()));
    let offset = source
        .find(text)
        .expect("the span text occurs in the source");
    Span::new(source_file, SpanRange::new(offset, text.len()))
}

pub(super) fn round_trip(program: &Program) {
    let encoded = serde_json::to_string(program).expect("a program serializes");
    let decoded: Program = serde_json::from_str(&encoded).expect("a program deserializes");
    assert_eq!(&decoded, program);
}
