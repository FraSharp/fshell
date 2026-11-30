// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::redir::Redir;
use crate::word::Word;
use fshell_core::{BinOp, Param, SourceFile, Span, TypeConstraint, Val};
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

/// A statement.
///
/// The source location lives in each variant: matching a node to report
/// against it never needs a side table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Stmt {
    Pipeline(Pipeline),
    Assign {
        name: String,
        value: Word,
        span: Span,
    },
    Let {
        name: String,
        ty: Option<TypeConstraint>,
        value: Expr,
        span: Span,
    },
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Vec<Stmt>,
        span: Span,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
        span: Span,
    },
    For {
        var: String,
        iter: ForIter,
        body: Vec<Stmt>,
        span: Span,
    },
    /// POSIX `case`; native `match` lowers here too.
    Case {
        subject: Word,
        arms: Vec<CaseArm>,
        span: Span,
    },
    FnDef {
        name: String,
        params: Vec<Param>,
        body: Vec<Stmt>,
        span: Span,
    },
    Return(Option<Expr>, Span),
    Break(Span),
    Continue(Span),
    Try {
        body: Vec<Stmt>,
        catch: Option<Catch>,
        finally_body: Vec<Stmt>,
        span: Span,
    },
    WithCaps {
        caps: Vec<Expr>,
        body: Vec<Stmt>,
        span: Span,
    },
    Background(Box<Stmt>, Span),
    Redirected {
        inner: Box<Stmt>,
        redirs: Vec<Redir>,
        span: Span,
    },
    /// `( … )`: a fork point.
    Subshell {
        body: Vec<Stmt>,
        span: Span,
    },
    /// `! pipeline`.
    Negated {
        inner: Box<Stmt>,
        span: Span,
    },
    Expr(Expr, Span),
}

/// What a `for` statement iterates over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ForIter {
    /// One iteration per word: `for i in a b`.
    Words(Vec<Word>),
    /// One iteration per value the expression yields: `for n in [1, 2]`.
    Expr(Expr),
}

/// One arm of a `case` or `match`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseArm {
    /// The arm's pattern words. Which characters are pattern syntax follows
    /// each fragment's quoting; a lowerer compiles them for matching.
    pub patterns: Vec<Word>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// The `catch` half of a `try`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Catch {
    /// The name the diagnostic record is bound to inside the body.
    pub var: String,
    /// Catch command failures as well as engine failures.
    pub status: bool,
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// An expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    /// A value known at lowering time.
    Value(Val, Span),
    /// A variable read.
    Var {
        name: String,
        span: Span,
    },
    /// An expansion-bearing word; the word's properties decide whether its
    /// result splits or globs.
    Word(Word),
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    Not(Box<Expr>, Span),
    Member {
        expr: Box<Expr>,
        member: String,
        span: Span,
    },
    /// A pipeline whose captured output is the value.
    Pipeline(Pipeline),
    /// `$( … )`: a statement list whose captured output is the value.
    Subst {
        body: Vec<Stmt>,
        span: Span,
    },
    /// `$(( … ))` and native arithmetic.
    Arith(Box<Expr>, Span),
    /// The condition, the value when it holds, and the value otherwise.
    Cond(Box<Expr>, Box<Expr>, Box<Expr>, Span),
}

/// A pipeline: stages joined by `|`, in source order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pipeline {
    pub stages: Vec<Stage>,
    pub span: Span,
}

/// One stage of a pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    /// The command the stage runs. A stage that only redirects has none.
    pub command: Option<Command>,
    /// Redirections, applied in source order.
    pub redirects: Vec<Redir>,
    pub span: Span,
}

/// A command: the assignments evaluated before it, the word that names it and
/// its operands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    /// Temporary environment assignments, in source order. A POSIX assignment
    /// value is a word, which keeps the tilde property its source gives it.
    pub assignments: Vec<(String, Expr)>,
    /// The word whose expansion names the command to resolve.
    pub name: Word,
    /// Operands, evaluated left to right.
    pub args: Vec<Expr>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redir::{Descriptor, RedirKind};
    use crate::word::{SplitMode, TildeMode, WordPart};
    use fshell_core::{QuoteKind, SpanRange};

    fn source() -> Arc<SourceFile> {
        Arc::new(SourceFile::command_line("echo hi >&2"))
    }

    fn located(offset: usize, len: usize) -> Span {
        Span::new(source(), SpanRange::new(offset, len))
    }

    fn word(text: &str, offset: usize) -> Word {
        Word::new(
            vec![WordPart::Lit {
                text: text.to_string(),
                quote: QuoteKind::Unquoted,
            }],
            located(offset, text.len()),
        )
        .expect("a located literal word")
    }

    fn program() -> Program {
        let command = Command {
            assignments: Vec::new(),
            name: word("echo", 0),
            args: vec![Expr::Word(word("hi", 5))],
        };
        let stage = Stage {
            command: Some(command),
            redirects: vec![
                Redir::located(
                    Some(2),
                    RedirKind::Descriptor(Descriptor::Fd(1)),
                    located(8, 2),
                )
                .expect("a located redirection"),
            ],
            span: located(0, 10),
        };
        Program {
            items: vec![Stmt::Pipeline(Pipeline {
                stages: vec![stage],
                span: located(0, 10),
            })],
            source: source(),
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
        let mut word = word("*.txt", 0);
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
