// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Fixtures shared by the native lowering specifications.

use std::sync::Arc;

use fshell_core::{Parser, QuoteKind, SourceFile, Span, SpanRange};
use fshell_ir::{
    Argument, Command, Expr, Pipeline, Program, SimpleCommand, Stage, StageOp, Stmt, VarModifier,
    Word, WordPart,
};

pub(super) struct Lowered {
    pub(super) program: Program,
}

impl Lowered {
    pub(super) fn new(source: &str) -> Self {
        let source_file = Arc::new(SourceFile::eval(source.to_string()));
        let statements = Parser::new(source)
            .with_source(source_file)
            .parse_statements()
            .expect("the specification source parses");
        Self {
            program: fshell_ir::lower::program(&statements),
        }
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

    pub(super) fn span_last(&self, text: &str) -> Span {
        let offset = self
            .program
            .source
            .source_text()
            .rfind(text)
            .expect("the span text occurs in the source");
        Span::new(
            self.program.source.clone(),
            SpanRange::new(offset, text.len()),
        )
    }

    pub(super) fn span_after(&self, anchor: &str, text: &str) -> Span {
        let source = self.program.source.source_text();
        let start = source
            .find(anchor)
            .expect("the anchor occurs in the source")
            + anchor.len();
        let offset = source[start..]
            .find(text)
            .map(|offset| offset + start)
            .expect("the span text occurs after the anchor");
        Span::new(
            self.program.source.clone(),
            SpanRange::new(offset, text.len()),
        )
    }

    pub(super) fn word_at(&self, text: &str, quote: QuoteKind, span: Span) -> Word {
        Word::new(
            vec![WordPart::Lit {
                text: text.to_string(),
                quote,
            }],
            span,
        )
        .expect("a literal word has a fragment and a span")
    }

    pub(super) fn pipeline(&self, text: &str, name: &str) -> Pipeline {
        self.pipeline_at(name, self.span(text))
    }

    pub(super) fn pipeline_at(&self, name: &str, span: Span) -> Pipeline {
        let command = Command::Simple(SimpleCommand {
            assignments: Vec::new(),
            name: Some(
                Word::new(
                    vec![WordPart::Lit {
                        text: name.to_string(),
                        quote: QuoteKind::Unquoted,
                    }],
                    span.clone(),
                )
                .expect("a literal word has a fragment and a span"),
            ),
            args: Vec::new(),
            span: span.clone(),
        });
        Pipeline {
            timed: None,
            negated: false,
            stages: vec![Stage {
                command: Some(command),
                redirects: Vec::new(),
                span: span.clone(),
            }],
            span,
        }
    }

    pub(super) fn with_expr_arg(&self, mut pipeline: Pipeline, argument: Expr) -> Pipeline {
        let Some(Command::Simple(command)) = &mut pipeline.stages[0].command else {
            unreachable!("the fixture stage is a simple command");
        };
        command.args.push(Argument::Word(argument));
        pipeline
    }

    pub(super) fn with_arg(&self, pipeline: Pipeline, text: &str, arg: &str) -> Pipeline {
        let argument = Expr::Word(self.word_at(arg, QuoteKind::Unquoted, self.span(text)));
        self.with_expr_arg(pipeline, argument)
    }

    pub(super) fn stage(&self, op: StageOp, span: Span) -> Stage {
        Stage {
            command: Some(Command::Stage(op)),
            redirects: Vec::new(),
            span,
        }
    }
}

pub(super) fn assert_expression(source: &str, build: impl FnOnce(&Lowered, &Span) -> Expr) {
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let [Stmt::Expr(actual, statement_span)] = lowered.program.items.as_slice() else {
        unreachable!(
            "{source:?} lowers to one expression statement: {:?}",
            lowered.program.items
        );
    };
    assert_eq!(statement_span, &span, "statement span for {source:?}");
    assert_eq!(actual, &build(&lowered, &span), "expression for {source:?}");
}

pub(super) fn assert_statement(source: &str, build: impl FnOnce(&Lowered, &Span) -> Stmt) {
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let [actual] = lowered.program.items.as_slice() else {
        unreachable!(
            "{source:?} lowers to one statement: {:?}",
            lowered.program.items
        );
    };
    assert_eq!(actual, &build(&lowered, &span), "statement for {source:?}");
}

pub(super) fn assert_let_value(source: &str, build: impl FnOnce(&Lowered, &Span) -> Expr) {
    let lowered = Lowered::new(source);
    let [Stmt::Let { value, .. }] = lowered.program.items.as_slice() else {
        unreachable!("{source:?} lowers to one let: {:?}", lowered.program.items);
    };
    let span = lowered.span(source);
    assert_eq!(value, &build(&lowered, &span), "let value for {source:?}");
}

pub(super) fn assert_modifier(
    source: &str,
    needle: &str,
    build: impl FnOnce(&Lowered, &Span) -> VarModifier,
) {
    let lowered = Lowered::new(source);
    let span = lowered.span(needle);
    let [Stmt::Let { value, .. }] = lowered.program.items.as_slice() else {
        unreachable!("{source:?} lowers to one let: {:?}", lowered.program.items);
    };
    let Expr::VarWithModifier {
        name,
        modifier,
        span: actual_span,
    } = value
    else {
        unreachable!("{source:?} lowers to a modified variable: {value:?}");
    };
    assert_eq!(name, "p");
    assert_eq!(actual_span, &span);
    assert_eq!(modifier, &build(&lowered, &span), "modifier for {source:?}");
}
