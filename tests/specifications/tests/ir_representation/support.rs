// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Fixtures shared by the IR representation specifications: a source file and
//! the span builder over it, plus the JSON round-trip assertion.

use fshell_core::{QuoteKind, SourceFile, Span, SpanRange};
use fshell_ir::{
    Argument, Command, Expr, ParamExpansion, ParamName, ParamOp, Pipeline, Program, Redir,
    SimpleCommand, Stage, Stmt, Word, WordPart,
};
use std::sync::Arc;

/// A source file and the span builder over it, so a program's nodes all index
/// the text the program carries.
pub(super) struct Located {
    source: Arc<SourceFile>,
}

impl Located {
    pub(super) fn new() -> Self {
        Self {
            source: Arc::new(SourceFile::command_line(
                "if while until for case time coproc break continue a=( [0]=x ) && || \
                 [ $(( 1 + 2 )) ] <( ls ) >( cat ) &> >| >& 2>&1- ${x:-y} [[ -d dir ]] ~user and padding",
            )),
        }
    }

    pub(super) fn at(&self, offset: usize, len: usize) -> Span {
        Span::new(self.source.clone(), SpanRange::new(offset, len))
    }

    pub(super) fn lit(&self, text: &str) -> WordPart {
        WordPart::Lit {
            text: text.to_string(),
            quote: QuoteKind::Unquoted,
        }
    }

    pub(super) fn word_of(&self, parts: Vec<WordPart>, offset: usize, len: usize) -> Word {
        Word::new(parts, self.at(offset, len)).expect("a located word with fragments")
    }

    pub(super) fn word(&self, text: &str, offset: usize) -> Word {
        let part = self.lit(text);
        self.word_of(vec![part], offset, text.len())
    }

    pub(super) fn command(&self, name: &str, args: Vec<Argument>, offset: usize) -> Command {
        Command::Simple(SimpleCommand {
            assignments: Vec::new(),
            name: Some(self.word(name, offset)),
            args,
            span: self.at(offset, name.len()),
        })
    }

    pub(super) fn call(&self, name: &str, args: &[&str], offset: usize) -> Command {
        let args = args
            .iter()
            .enumerate()
            .map(|(i, arg)| Argument::Word(Expr::Word(self.word(arg, offset + i))))
            .collect();
        self.command(name, args, offset)
    }

    pub(super) fn stage(
        &self,
        command: Option<Command>,
        redirects: Vec<Redir>,
        offset: usize,
        len: usize,
    ) -> Stage {
        Stage {
            command,
            redirects,
            span: self.at(offset, len),
        }
    }

    pub(super) fn pipeline(&self, stages: Vec<Stage>, offset: usize, len: usize) -> Pipeline {
        Pipeline {
            timed: None,
            negated: false,
            stages,
            span: self.at(offset, len),
        }
    }

    pub(super) fn call_pipeline(&self, name: &str, args: &[&str], offset: usize) -> Pipeline {
        let stage = self.stage(Some(self.call(name, args, offset)), Vec::new(), offset, 1);
        self.pipeline(vec![stage], offset, 1)
    }

    pub(super) fn program(&self, items: Vec<Stmt>) -> Program {
        Program {
            items,
            source: self.source.clone(),
        }
    }

    /// `echo <expansion>`: a word whose only fragment is one parameter
    /// expansion, quoted as written.
    pub(super) fn expansion(
        &self,
        name: ParamName,
        indirect: bool,
        op: ParamOp,
        quote: QuoteKind,
        offset: usize,
    ) -> Stmt {
        let expansion = ParamExpansion {
            name,
            indirect,
            op,
            span: self.at(offset, 1),
        };
        let word = self.word_of(
            vec![WordPart::Expr {
                expr: Box::new(Expr::Param(Box::new(expansion))),
                quote,
            }],
            offset,
            1,
        );
        let command = self.command("echo", vec![Argument::Word(Expr::Word(word))], offset);
        let stage = self.stage(Some(command), Vec::new(), offset, 1);
        Stmt::Pipeline(self.pipeline(vec![stage], offset, 1))
    }
}

pub(super) fn round_trip(program: &Program) {
    let encoded = serde_json::to_string(program).expect("a program serializes");
    let decoded: Program = serde_json::from_str(&encoded).expect("a program deserializes");
    assert_eq!(&decoded, program);
}
