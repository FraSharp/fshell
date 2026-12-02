// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::expr::Expr;
use crate::redir::Redir;
use crate::stage::StageOp;
use crate::stmt::Stmt;
use crate::word::Word;
use fshell_core::{SourceFile, Span};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One shell program in either syntax.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Program {
    /// Top-level statements in source order.
    pub items: Vec<Stmt>,
    /// The text the program's spans index, so diagnostics render snippets
    /// without re-parsing.
    pub source: Arc<SourceFile>,
}

/// A pipeline: stages joined by `|`, in source order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pipeline {
    /// `time` or `time -p` before the pipeline.
    pub timed: Option<Timed>,
    /// `!`: the pipeline's status is inverted.
    pub negated: bool,
    pub stages: Vec<Stage>,
    pub span: Span,
}

/// The timing a `time` prefix asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Timed {
    /// `time`: bash's `real`, `user` and `sys` report.
    Default,
    /// `time -p`: POSIX's one-line-per-value report.
    Posix,
}

/// One pipeline stage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    /// The command the stage runs. A stage that only redirects has none.
    pub command: Option<Command>,
    /// Redirections, applied in source order.
    pub redirects: Vec<Redir>,
    pub span: Span,
}

/// What a pipeline stage runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Command {
    /// A simple command: the assignments evaluated before it, the word that
    /// names it and its operands.
    Simple(SimpleCommand),
    /// A compound command or a function definition. Boxing keeps the enum
    /// small; the statement says which construct it is.
    Compound(Box<Stmt>),
    /// A native pipeline stage keyword rather than a command.
    Stage(StageOp),
}

/// A simple command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimpleCommand {
    /// Temporary environment assignments, in source order.
    pub assignments: Vec<Assignment>,
    /// The word whose expansion names the command to resolve; a command that
    /// only assigns has none.
    pub name: Option<Word>,
    /// Operands, evaluated left to right.
    pub args: Vec<Argument>,
    /// The command's own extent, from its first assignment or word through
    /// its last. Redirections are the stage's.
    pub span: Span,
}

/// One operand of a simple command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Argument {
    /// A word, evaluated to text.
    Word(Expr),
    /// An assignment written where an operand goes, as in `local x=1`: the
    /// command decides whether it assigns or reads as text.
    Assignment(Assignment),
}

/// One `name=value` assignment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assignment {
    pub target: AssignmentTarget,
    pub value: AssignValue,
    /// `+=`: append to the current value instead of replacing it.
    pub append: bool,
    pub span: Span,
}

/// The variable an assignment writes to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AssignmentTarget {
    /// `name=value`.
    Variable(String),
    /// `name[subscript]=value`: the subscript stays a word because an indexed
    /// array evaluates it and an associative array uses its expanded text as
    /// the key; a quoted or spaced key must keep its word structure.
    Element { name: String, index: Word },
}

/// What an assignment stores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AssignValue {
    /// A scalar value: `name=word`.
    Scalar(Word),
    /// An array: `name=( … )`.
    Array(Vec<ArrayElement>),
}

/// One `[key=]value` element of an array assignment.
///
/// The element has no location of its own: the source parser records none,
/// and its key and value words carry theirs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArrayElement {
    /// `[key]=`: the subscript as written, when one is written. It stays a
    /// word because an indexed array evaluates it and an associative array
    /// uses its expanded text as the key; quoted and spaced keys are part of
    /// the word.
    pub key: Option<Word>,
    pub value: Word,
}

/// One statement of an and-or list, with the operator that guards it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AndOr {
    pub op: AndOrOp,
    pub stmt: Box<Stmt>,
}

/// The operator joining one statement to the list's previous status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AndOrOp {
    /// `&&`: run the statement when the status so far is success.
    And,
    /// `||`: run the statement when the status so far is failure.
    Or,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redir::{Descriptor, DupDirection, RedirKind};
    use crate::word::{SplitMode, TildeMode, WordPart};
    use fshell_core::{QuoteKind, SpanRange};

    fn word(text: &str, span: Span) -> Word {
        Word::new(
            vec![WordPart::Lit {
                text: text.to_string(),
                quote: QuoteKind::Unquoted,
            }],
            span,
        )
        .expect("a located literal word")
    }

    fn program() -> Program {
        let source = Arc::new(SourceFile::command_line("echo hi >&2"));
        let at = |offset: usize, len: usize| Span::new(source.clone(), SpanRange::new(offset, len));
        let command = Command::Simple(SimpleCommand {
            assignments: Vec::new(),
            name: Some(word("echo", at(0, 4))),
            args: vec![Argument::Word(Expr::Word(word("hi", at(5, 2))))],
            span: at(0, 7),
        });
        let stage = Stage {
            command: Some(command),
            redirects: vec![
                Redir::located(
                    Some(2),
                    RedirKind::Dup {
                        direction: DupDirection::Output,
                        target: Descriptor::Fd(1),
                    },
                    at(8, 2),
                )
                .expect("a located redirection"),
            ],
            span: at(0, 10),
        };
        Program {
            items: vec![Stmt::Pipeline(Pipeline {
                timed: None,
                negated: false,
                stages: vec![stage],
                span: at(0, 10),
            })],
            source,
        }
    }

    #[test]
    fn a_program_round_trips_through_serde() {
        let program = program();
        let encoded = serde_json::to_string(&program).expect("a program serializes");
        let decoded: Program = serde_json::from_str(&encoded).expect("a program deserializes");
        assert_eq!(decoded, program);
    }

    #[test]
    fn a_deserialized_span_keeps_its_range_and_loses_its_source() {
        let program = program();
        let encoded = serde_json::to_string(&program).expect("a program serializes");
        let decoded: Program = serde_json::from_str(&encoded).expect("a program deserializes");
        assert!(decoded.items.iter().all(|item| match item {
            Stmt::Pipeline(pipeline) => {
                pipeline.span.is_detached()
                    && pipeline.span.offset() == 0
                    && pipeline.span.len() == 10
            }
            _ => false,
        }));
    }

    #[test]
    fn lowered_words_carry_their_own_semantics() {
        let mut word = word(
            "*.txt",
            Span::new(
                Arc::new(SourceFile::command_line("*.txt")),
                SpanRange::new(0, 5),
            ),
        );
        word.split = SplitMode::Ifs;
        word.glob = true;
        word.tilde = TildeMode::Leading;
        let encoded = serde_json::to_string(&word).expect("a word serializes");
        let decoded: Word = serde_json::from_str(&encoded).expect("a word deserializes");
        assert_eq!(decoded.split, SplitMode::Ifs);
        assert!(decoded.glob);
        assert_eq!(decoded.tilde, TildeMode::Leading);
    }
}
