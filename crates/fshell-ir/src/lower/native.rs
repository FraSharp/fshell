// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native syntax lowering.
//!
//! Every match over the native AST is exhaustive. A new parser variant must
//! be taught to the IR before this module compiles, so the lowered tree cannot
//! silently drift from the language.
//!
//! Native words are never split on `IFS`, never globbed and never grow a tilde
//! expansion: [`Word::new`] gives them those semantics, and the lowerer only
//! supplies fragments. A fragment keeps the quoting the parser recorded.
//!
//! `Spanned` is transparent: its span belongs to the node it wraps. Where a
//! native node has no span of its own (for example a primitive operand inside a
//! binary expression), the nearest enclosing span is used, so every IR node
//! still points at the source that produced it. A native redirection records
//! no span at all, so its [`Redir`] says so through [`Redir::without_source`].

use std::sync::Arc;

use crate::expr::VarModifier;
use crate::pattern::MatchField;
use crate::program::{
    AndOr, AndOrOp, Argument, AssignValue, Assignment, AssignmentTarget, Command, SimpleCommand,
    Stage,
};
use crate::stmt::Catch;
use crate::{
    Condition, Descriptor, DupDirection, Expr, FileMode, ForIter, LiteralPattern, MatchArm,
    MatchPattern, OnHandler, Pipeline, Program, Redir, RedirKind, StageOp, Stmt, Word, WordPart,
};
use fshell_core::{
    Expr as NativeExpr, LiteralPattern as NativeLiteralPattern, MatchArm as NativeMatchArm,
    MatchPattern as NativeMatchPattern, OnHandler as NativeOnHandler, ParamModifier,
    Pipeline as NativePipeline, PipelineStage as NativeStage, QuoteKind, SourceFile, Span,
    SpanRange, Stmt as NativeStmt, StringPart, Val,
};

/// Lower a parsed native program.
///
/// The source is recovered from the statements' spans. A program with no
/// located statement (for example an empty script) gets an empty command-line
/// source, because the IR program always names the source it came from.
pub fn program(statements: &[NativeStmt]) -> Program {
    let source = statements
        .iter()
        .find_map(source_of_statement)
        .unwrap_or_else(|| Arc::new(SourceFile::command_line("")));
    program_with_source(statements, source)
}

/// Lower a parsed native program against the source its spans came from.
pub fn program_with_source(statements: &[NativeStmt], source: Arc<SourceFile>) -> Program {
    let fallback = Span::new(source.clone(), SpanRange::new(0, 0));
    let lowerer = Lowerer { source: &source };
    Program {
        items: lowerer.statements(statements, &fallback),
        source,
    }
}

/// Lower one statement, returning `None` for a native comment.
pub fn statement(statement: &NativeStmt, span: &Span) -> Option<Stmt> {
    let source = span
        .source()
        .cloned()
        .unwrap_or_else(|| Arc::new(SourceFile::command_line("")));
    Lowerer { source: &source }.statement(statement, span)
}

/// Lower the statements of a block.
pub fn statements(statements: &[NativeStmt], span: &Span) -> Vec<Stmt> {
    let source = span
        .source()
        .cloned()
        .unwrap_or_else(|| Arc::new(SourceFile::command_line("")));
    Lowerer { source: &source }.statements(statements, span)
}

/// Lower one expression, using `span` for nodes that carry no span of their
/// own.
pub fn expression(expression: &NativeExpr, span: &Span) -> Expr {
    let source = span
        .source()
        .cloned()
        .unwrap_or_else(|| Arc::new(SourceFile::command_line("")));
    Lowerer { source: &source }.expression(expression, span)
}

struct Lowerer<'a> {
    source: &'a Arc<SourceFile>,
}

impl Lowerer<'_> {
    fn statements(&self, statements: &[NativeStmt], fallback: &Span) -> Vec<Stmt> {
        statements
            .iter()
            .filter_map(|statement| self.statement(statement, fallback))
            .collect()
    }

    fn statement(&self, statement: &NativeStmt, fallback: &Span) -> Option<Stmt> {
        let span = self.statement_span(statement, fallback);
        match statement {
            NativeStmt::Spanned { stmt, .. } => self.statement(stmt, &span),
            NativeStmt::And(..) | NativeStmt::Or(..) => self.chain(statement, &span),
            NativeStmt::Local { name, ty, expr } => Some(Stmt::Local {
                name: name.clone(),
                ty: ty.clone(),
                value: expr.as_ref().map(|expr| self.expression(expr, &span)),
                span,
            }),
            NativeStmt::Let { name, ty, expr } => Some(Stmt::Let {
                name: name.clone(),
                ty: ty.clone(),
                value: self.expression(expr, &span),
                span,
            }),
            NativeStmt::Assign { name, expr } => Some(Stmt::Assign {
                name: name.clone(),
                value: self.expression(expr, &span),
                span,
            }),
            NativeStmt::Update { name, op, expr } => Some(Stmt::Assign {
                name: name.clone(),
                value: Expr::Binary {
                    op: *op,
                    lhs: Box::new(Expr::Var {
                        name: name.clone(),
                        span: span.clone(),
                    }),
                    rhs: Box::new(self.expression(expr, &span)),
                    span: span.clone(),
                },
                span,
            }),
            NativeStmt::FnDef {
                name,
                params,
                ret_type,
                body,
            } => Some(Stmt::FnDef {
                name: name.clone(),
                params: params.clone(),
                ret_type: ret_type.clone(),
                body: Box::new(Stmt::Group {
                    body: self.statements(body, &span),
                    span: span.clone(),
                }),
                redirects: Vec::new(),
                span,
            }),
            NativeStmt::Match { expr, arms } => Some(Stmt::Match {
                subject: self.expression(expr, &span),
                arms: arms.iter().map(|arm| self.match_arm(arm, &span)).collect(),
                span,
            }),
            NativeStmt::TryCatch {
                try_body,
                catch,
                finally_body,
            } => Some(Stmt::Try {
                body: self.statements(try_body, &span),
                catch: catch.as_ref().map(|catch| Catch {
                    var: catch.var.clone(),
                    status: catch.status,
                    body: self.statements(&catch.body, &span),
                    span: span.clone(),
                }),
                finally_body: finally_body
                    .as_ref()
                    .map(|body| self.statements(body, &span))
                    .unwrap_or_default(),
                span,
            }),
            NativeStmt::WithCaps { caps, body } => Some(Stmt::WithCaps {
                caps: caps
                    .iter()
                    .map(|capability| self.expression(capability, &span))
                    .collect(),
                body: self.statements(body, &span),
                span,
            }),
            NativeStmt::ReactiveCell { name, pipeline } => Some(Stmt::ReactiveCell {
                name: name.clone(),
                pipeline: self.pipeline(pipeline, &span),
                span,
            }),
            NativeStmt::ReactiveCellEvery {
                name,
                duration,
                unit,
                body,
            } => Some(Stmt::ReactiveCellEvery {
                name: name.clone(),
                duration: *duration,
                unit: *unit,
                body: self.statements(body, &span),
                span,
            }),
            NativeStmt::Unsafe { body } => Some(Stmt::Unsafe {
                body: self.statements(body, &span),
                span,
            }),
            NativeStmt::Source { path, bash } => Some(Stmt::Source {
                path: self.expression(path, &span),
                bash: *bash,
                span,
            }),
            NativeStmt::PosixBlock { body } => Some(Stmt::PosixBlock {
                source: body.clone(),
                span,
            }),
            NativeStmt::While { condition, body } => Some(Stmt::While {
                cond: Condition::Value(self.expression(condition, &span)),
                body: self.statements(body, &span),
                span,
            }),
            NativeStmt::For { var, iter, body } => Some(Stmt::For {
                var: var.clone(),
                iter: ForIter::Expr(self.expression(iter, &span)),
                body: self.statements(body, &span),
                span,
            }),
            NativeStmt::Break => Some(Stmt::Break { count: None, span }),
            NativeStmt::Continue => Some(Stmt::Continue { count: None, span }),
            NativeStmt::Return(expr) => {
                Some(Stmt::Return(Some(self.expression(expr, &span)), span))
            }
            NativeStmt::Exit(code) => Some(Stmt::Exit {
                code: code.as_ref().map(|code| self.expression(code, &span)),
                span,
            }),
            NativeStmt::On { signal, handler } => Some(Stmt::On {
                signal: signal.clone(),
                handler: match handler {
                    NativeOnHandler::Block(body) => OnHandler::Block(self.statements(body, &span)),
                    NativeOnHandler::FunctionName(name) => OnHandler::FunctionName(name.clone()),
                },
                span,
            }),
            NativeStmt::Background(statement) => Some(Stmt::Background(
                Box::new(self.statement(statement, &span)?),
                span,
            )),
            NativeStmt::Every {
                duration,
                unit,
                body,
            } => Some(Stmt::Every {
                duration: *duration,
                unit: *unit,
                body: self.statements(body, &span),
                span,
            }),
            NativeStmt::Comment(_) => None,
            NativeStmt::Expr(expr) => Some(Stmt::Expr(self.expression(expr, &span), span)),
        }
    }

    fn chain(&self, statement: &NativeStmt, fallback: &Span) -> Option<Stmt> {
        let span = self.statement_span(statement, fallback);
        match statement {
            NativeStmt::Spanned { stmt, .. } => self.chain(stmt, &span),
            NativeStmt::And(lhs, rhs) => self.and_or(lhs, AndOrOp::And, rhs, &span),
            NativeStmt::Or(lhs, rhs) => self.and_or(lhs, AndOrOp::Or, rhs, &span),
            other => self.statement(other, &span),
        }
    }

    fn and_or(&self, lhs: &NativeStmt, op: AndOrOp, rhs: &NativeStmt, span: &Span) -> Option<Stmt> {
        let (first, mut rest) = self.chain_parts(lhs, span)?;
        rest.push(AndOr {
            op,
            stmt: Box::new(self.statement(rhs, span)?),
        });
        Some(Stmt::AndOr {
            first: Box::new(first),
            rest,
            span: span.clone(),
        })
    }

    fn chain_parts(&self, statement: &NativeStmt, fallback: &Span) -> Option<(Stmt, Vec<AndOr>)> {
        let span = self.statement_span(statement, fallback);
        match statement {
            NativeStmt::Spanned { stmt, .. } => self.chain_parts(stmt, &span),
            NativeStmt::And(lhs, rhs) => {
                let (first, mut rest) = self.chain_parts(lhs, &span)?;
                rest.push(AndOr {
                    op: AndOrOp::And,
                    stmt: Box::new(self.statement(rhs, &span)?),
                });
                Some((first, rest))
            }
            NativeStmt::Or(lhs, rhs) => {
                let (first, mut rest) = self.chain_parts(lhs, &span)?;
                rest.push(AndOr {
                    op: AndOrOp::Or,
                    stmt: Box::new(self.statement(rhs, &span)?),
                });
                Some((first, rest))
            }
            other => self.statement(other, &span).map(|stmt| (stmt, Vec::new())),
        }
    }

    fn expression(&self, expression: &NativeExpr, fallback: &Span) -> Expr {
        let span = self.expression_span(expression, fallback);
        match expression {
            NativeExpr::Spanned { expr, .. } => self.expression(expr, &span),
            NativeExpr::Null => Expr::Value(Val::Null, span),
            NativeExpr::Bool(value) => Expr::Value(Val::Bool(*value), span),
            NativeExpr::Int(value) => Expr::Value(Val::Int(*value), span),
            NativeExpr::Float(value) => Expr::Value(Val::Float(*value), span),
            NativeExpr::String(parts) => Expr::Word(self.word_from_parts(parts, &span)),
            NativeExpr::Ident(name) => Expr::Ident {
                name: name.clone(),
                span,
            },
            NativeExpr::List(elements) => Expr::List {
                elements: elements
                    .iter()
                    .map(|element| self.expression(element, &span))
                    .collect(),
                span,
            },
            NativeExpr::Range(range) => Expr::Range {
                range: *range,
                span,
            },
            NativeExpr::Map(entries) => Expr::Map {
                entries: entries
                    .iter()
                    .map(|(key, value)| (key.clone(), self.expression(value, &span)))
                    .collect(),
                span,
            },
            NativeExpr::Variable(name) => Expr::Var {
                name: name.clone(),
                span,
            },
            NativeExpr::BinaryOp { op, lhs, rhs, .. } => Expr::Binary {
                op: *op,
                lhs: Box::new(self.expression(lhs, &span)),
                rhs: Box::new(self.expression(rhs, &span)),
                span,
            },
            NativeExpr::Not(expr) => Expr::Not(Box::new(self.expression(expr, &span)), span),
            NativeExpr::Neg(expr) => Expr::Neg(Box::new(self.expression(expr, &span)), span),
            NativeExpr::MemberAccess { expr, member } => Expr::Member {
                expr: Box::new(self.expression(expr, &span)),
                member: member.clone(),
                span,
            },
            NativeExpr::Pipeline(pipeline) => Expr::Pipeline(self.pipeline(pipeline, &span)),
            NativeExpr::InlinePipeline(pipeline) => {
                Expr::InlinePipeline(self.pipeline(pipeline, &span))
            }
            NativeExpr::Substitution(body) => Expr::Subst {
                body: self.statements(body, &span),
                span,
            },
            NativeExpr::VarWithModifier { name, modifier } => Expr::VarWithModifier {
                name: name.clone(),
                modifier: self.modifier(modifier, &span),
                span,
            },
            NativeExpr::ProcessSubst {
                direction,
                pipeline,
            } => Expr::ProcSub {
                direction: *direction,
                body: vec![Stmt::Pipeline(self.pipeline(pipeline, &span))],
                span,
            },
            NativeExpr::ArithmeticExpansion(expr) => {
                Expr::ArithExpansion(Box::new(self.expression(expr, &span)), span)
            }
            NativeExpr::AnsiCQuote(text) => {
                Expr::Word(self.literal_word(text, QuoteKind::Single, &span))
            }
            NativeExpr::RawMultiLineString(text) => {
                Expr::Word(self.literal_word(text, QuoteKind::Single, &span))
            }
            NativeExpr::MultiLineString { parts } => Expr::Word(self.word_from_parts(parts, &span)),
            NativeExpr::If {
                condition,
                then_body,
                else_body,
            } => Expr::If {
                condition: Box::new(self.expression(condition, &span)),
                then_body: self.statements(then_body, &span),
                else_body: else_body.as_ref().map(|body| self.statements(body, &span)),
                span,
            },
        }
    }

    fn pipeline(&self, pipeline: &NativePipeline, fallback: &Span) -> Pipeline {
        let mut stages = Vec::new();
        let mut start = 0;
        for &boundary in &pipeline.boundaries {
            stages.push(self.pipeline_segment(&pipeline.stages[start..boundary], fallback));
            start = boundary;
        }
        stages.push(self.pipeline_segment(&pipeline.stages[start..], fallback));
        Pipeline {
            timed: None,
            negated: false,
            stages,
            span: fallback.clone(),
        }
    }

    fn pipeline_segment(&self, segment: &[NativeStage], fallback: &Span) -> Stage {
        let mut command = None;
        let mut redirects = Vec::new();
        let mut span = None;
        for stage in segment {
            if let Some(lowered) = self.command(stage, fallback) {
                if span.is_none() {
                    span = Some(self.command_span(stage, fallback));
                }
                command = Some(lowered);
            }
            if let Some(redirect) = self.redirect(stage, fallback) {
                redirects.push(redirect);
            }
        }
        Stage {
            command,
            redirects,
            span: span.unwrap_or_else(|| fallback.clone()),
        }
    }

    fn command(&self, stage: &NativeStage, fallback: &Span) -> Option<Command> {
        match stage {
            NativeStage::CommandCall {
                name,
                args,
                env,
                span,
            } => Some(Command::Simple(SimpleCommand {
                assignments: env
                    .iter()
                    .map(|(name, value)| Assignment {
                        target: AssignmentTarget::Variable(name.clone()),
                        append: false,
                        value: AssignValue::Scalar(self.word_of_expression(value, span)),
                        span: span.clone(),
                    })
                    .collect(),
                name: Some(self.literal_word(name, QuoteKind::Unquoted, span)),
                args: args
                    .iter()
                    .map(|argument| Argument::Word(self.expression(argument, span)))
                    .collect(),
                span: span.clone(),
            })),
            NativeStage::Filter { condition } => Some(Command::Stage(StageOp::Filter {
                condition: self.expression(condition, fallback),
            })),
            NativeStage::Map { projections } => Some(Command::Stage(StageOp::Map {
                projections: projections
                    .iter()
                    .map(|projection| self.expression(projection, fallback))
                    .collect(),
            })),
            NativeStage::Sort {
                column,
                descending,
                span,
            } => Some(Command::Stage(StageOp::Sort {
                column: column.clone(),
                descending: *descending,
                span: span.clone(),
            })),
            NativeStage::Mark { pattern } => Some(Command::Stage(StageOp::Mark {
                pattern: self.expression(pattern, fallback),
            })),
            NativeStage::Count => Some(Command::Stage(StageOp::Count)),
            NativeStage::Limit { amount } => Some(Command::Stage(StageOp::Limit {
                amount: self.expression(amount, fallback),
            })),
            NativeStage::BoundaryOperator { format } => {
                Some(Command::Stage(StageOp::Boundary { format: *format }))
            }
            NativeStage::Traverse { edge_label } => Some(Command::Stage(StageOp::Traverse {
                edge_label: self.expression(edge_label, fallback),
            })),
            NativeStage::Write { .. }
            | NativeStage::Read { .. }
            | NativeStage::FdRedirect { .. }
            | NativeStage::Heredoc { .. }
            | NativeStage::HereString { .. } => None,
        }
    }

    fn redirect(&self, stage: &NativeStage, fallback: &Span) -> Option<Redir> {
        let (fd, kind) = match stage {
            NativeStage::Write {
                path,
                append,
                redirect_stdout,
                redirect_stderr,
            } => {
                let mode = if *append {
                    FileMode::Append
                } else {
                    FileMode::Write
                };
                if *redirect_stdout && *redirect_stderr {
                    (
                        None,
                        RedirKind::Both {
                            path: self.expression(path, fallback),
                            append: *append,
                        },
                    )
                } else {
                    let fd = redirect_stderr.then_some(2);
                    (
                        fd,
                        RedirKind::File {
                            path: self.expression(path, fallback),
                            mode,
                        },
                    )
                }
            }
            NativeStage::Read { path } => (
                None,
                RedirKind::File {
                    path: self.expression(path, fallback),
                    mode: FileMode::Read,
                },
            ),
            NativeStage::FdRedirect { src_fd, dst_fd } => (
                u8::try_from(*src_fd).ok(),
                RedirKind::Dup {
                    direction: DupDirection::Output,
                    target: if *dst_fd < 0 {
                        Descriptor::Close
                    } else {
                        Descriptor::Fd(*dst_fd)
                    },
                },
            ),
            NativeStage::Heredoc {
                delimiter,
                content,
                strip_tabs,
                quoted,
            } => (
                None,
                RedirKind::Heredoc {
                    delimiter: self.literal_word(
                        delimiter,
                        if *quoted {
                            QuoteKind::Single
                        } else {
                            QuoteKind::Unquoted
                        },
                        fallback,
                    ),
                    content: self.word_of_expression(content, fallback),
                    strip_tabs: *strip_tabs,
                    quoted: *quoted,
                },
            ),
            NativeStage::HereString { content } => (
                None,
                RedirKind::HereString(self.expression(content, fallback)),
            ),
            NativeStage::CommandCall { .. }
            | NativeStage::Filter { .. }
            | NativeStage::Map { .. }
            | NativeStage::Sort { .. }
            | NativeStage::Mark { .. }
            | NativeStage::Count
            | NativeStage::Limit { .. }
            | NativeStage::BoundaryOperator { .. }
            | NativeStage::Traverse { .. } => return None,
        };
        Some(Redir::without_source(
            fd,
            kind,
            "the native parser records no span for a redirection",
        ))
    }

    fn command_span(&self, stage: &NativeStage, fallback: &Span) -> Span {
        match stage {
            NativeStage::CommandCall { span, .. } | NativeStage::Sort { span, .. } => span.clone(),
            NativeStage::Filter { condition }
            | NativeStage::Mark { pattern: condition }
            | NativeStage::Limit { amount: condition }
            | NativeStage::Traverse {
                edge_label: condition,
            } => self.expression_span(condition, fallback),
            NativeStage::Map { projections } => projections
                .first()
                .map(|projection| self.expression_span(projection, fallback))
                .unwrap_or_else(|| fallback.clone()),
            NativeStage::Count
            | NativeStage::BoundaryOperator { .. }
            | NativeStage::Write { .. }
            | NativeStage::Read { .. }
            | NativeStage::FdRedirect { .. }
            | NativeStage::Heredoc { .. }
            | NativeStage::HereString { .. } => fallback.clone(),
        }
    }

    fn modifier(&self, modifier: &ParamModifier, span: &Span) -> VarModifier {
        match modifier {
            ParamModifier::Tail => VarModifier::Tail,
            ParamModifier::Head => VarModifier::Head,
            ParamModifier::Root => VarModifier::Root,
            ParamModifier::Ext => VarModifier::Extension,
            ParamModifier::Default(value) => {
                VarModifier::Default(Box::new(self.expression(value, span)))
            }
            ParamModifier::AssignDefault(value) => {
                VarModifier::AssignDefault(Box::new(self.expression(value, span)))
            }
            ParamModifier::ErrorIfUnset(value) => {
                VarModifier::ErrorIfUnset(Box::new(self.expression(value, span)))
            }
            ParamModifier::Alternate(value) => {
                VarModifier::Alternate(Box::new(self.expression(value, span)))
            }
            ParamModifier::Substring { offset, length } => VarModifier::Substring {
                offset: *offset,
                length: *length,
            },
            ParamModifier::ShortestPrefix(value) => {
                VarModifier::ShortestPrefix(Box::new(self.expression(value, span)))
            }
            ParamModifier::LongestPrefix(value) => {
                VarModifier::LongestPrefix(Box::new(self.expression(value, span)))
            }
            ParamModifier::ShortestSuffix(value) => {
                VarModifier::ShortestSuffix(Box::new(self.expression(value, span)))
            }
            ParamModifier::LongestSuffix(value) => {
                VarModifier::LongestSuffix(Box::new(self.expression(value, span)))
            }
            ParamModifier::Replace {
                pattern,
                replacement,
                global,
            } => VarModifier::Replace {
                pattern: Box::new(self.expression(pattern, span)),
                replacement: Box::new(self.expression(replacement, span)),
                global: *global,
            },
            ParamModifier::StringLength => VarModifier::StringLength,
            ParamModifier::Upper => VarModifier::Upper,
            ParamModifier::Lower => VarModifier::Lower,
        }
    }

    fn match_arm(&self, arm: &NativeMatchArm, span: &Span) -> MatchArm {
        MatchArm {
            pattern: self.pattern(&arm.pattern, span),
            body: self.statements(&arm.body, span),
            span: span.clone(),
        }
    }

    fn pattern(&self, pattern: &NativeMatchPattern, span: &Span) -> MatchPattern {
        match pattern {
            NativeMatchPattern::Wildcard => MatchPattern::Wildcard(span.clone()),
            NativeMatchPattern::Bind(name) => MatchPattern::Bind {
                name: name.clone(),
                span: span.clone(),
            },
            NativeMatchPattern::Literal(literal) => MatchPattern::Literal {
                literal: self.literal(literal, span),
                span: span.clone(),
            },
            NativeMatchPattern::Map { fields, rest } => MatchPattern::Map {
                fields: fields
                    .iter()
                    .map(|(name, pattern)| MatchField {
                        name: name.clone(),
                        span: span.clone(),
                        pattern: self.pattern(pattern, span),
                    })
                    .collect(),
                rest: *rest,
                span: span.clone(),
            },
        }
    }

    fn literal(&self, literal: &NativeLiteralPattern, span: &Span) -> LiteralPattern {
        match literal {
            NativeLiteralPattern::Null => LiteralPattern::Null(span.clone()),
            NativeLiteralPattern::Bool(value) => LiteralPattern::Bool(*value, span.clone()),
            NativeLiteralPattern::Int(value) => LiteralPattern::Int(*value, span.clone()),
            NativeLiteralPattern::Float(value) => LiteralPattern::Float(*value, span.clone()),
            NativeLiteralPattern::String(value) => {
                LiteralPattern::String(value.clone(), span.clone())
            }
        }
    }

    fn word_from_parts(&self, parts: &[StringPart], span: &Span) -> Word {
        let parts = if parts.is_empty() {
            vec![WordPart::Lit {
                text: String::new(),
                quote: QuoteKind::Unquoted,
            }]
        } else {
            parts
                .iter()
                .map(|part| match part {
                    StringPart::Lit { text, quote } => WordPart::Lit {
                        text: text.clone(),
                        quote: *quote,
                    },
                    StringPart::Expr { expr, quote } => WordPart::Expr {
                        expr: Box::new(self.expression(expr, span)),
                        quote: *quote,
                    },
                })
                .collect()
        };
        self.word(parts, span)
    }

    fn word_of_expression(&self, expression: &NativeExpr, fallback: &Span) -> Word {
        match self.expression(expression, fallback) {
            Expr::Word(word) => word,
            other => self.word(
                vec![WordPart::Expr {
                    expr: Box::new(other),
                    quote: QuoteKind::Unquoted,
                }],
                fallback,
            ),
        }
    }

    fn literal_word(&self, text: &str, quote: QuoteKind, span: &Span) -> Word {
        self.word(
            vec![WordPart::Lit {
                text: text.to_string(),
                quote,
            }],
            span,
        )
    }

    fn word(&self, parts: Vec<WordPart>, span: &Span) -> Word {
        let span = if span.is_detached() {
            Span::new(self.source.clone(), SpanRange::new(0, 0))
        } else {
            span.clone()
        };
        Word::new(parts, span).expect("a native word always has at least one fragment")
    }

    fn statement_span(&self, statement: &NativeStmt, fallback: &Span) -> Span {
        match statement {
            NativeStmt::Spanned { span, .. } => span.clone(),
            NativeStmt::And(lhs, rhs) | NativeStmt::Or(lhs, rhs) => cover(
                self.statement_span(lhs, fallback),
                self.statement_span(rhs, fallback),
            ),
            NativeStmt::Background(statement) => self.statement_span(statement, fallback),
            NativeStmt::Expr(expression) => self.expression_span(expression, fallback),
            NativeStmt::Local { .. }
            | NativeStmt::Let { .. }
            | NativeStmt::Assign { .. }
            | NativeStmt::Update { .. }
            | NativeStmt::FnDef { .. }
            | NativeStmt::Match { .. }
            | NativeStmt::TryCatch { .. }
            | NativeStmt::WithCaps { .. }
            | NativeStmt::ReactiveCell { .. }
            | NativeStmt::ReactiveCellEvery { .. }
            | NativeStmt::Unsafe { .. }
            | NativeStmt::Source { .. }
            | NativeStmt::PosixBlock { .. }
            | NativeStmt::While { .. }
            | NativeStmt::For { .. }
            | NativeStmt::Break
            | NativeStmt::Continue
            | NativeStmt::Return(_)
            | NativeStmt::Exit(_)
            | NativeStmt::On { .. }
            | NativeStmt::Every { .. }
            | NativeStmt::Comment(_) => fallback.clone(),
        }
    }

    fn expression_span(&self, expression: &NativeExpr, fallback: &Span) -> Span {
        match expression {
            NativeExpr::Spanned { span, .. } => span.clone(),
            NativeExpr::BinaryOp { span, .. } => span.clone(),
            NativeExpr::Null
            | NativeExpr::Bool(_)
            | NativeExpr::Int(_)
            | NativeExpr::Float(_)
            | NativeExpr::String(_)
            | NativeExpr::Ident(_)
            | NativeExpr::List(_)
            | NativeExpr::Range(_)
            | NativeExpr::Map(_)
            | NativeExpr::Variable(_)
            | NativeExpr::Not(_)
            | NativeExpr::Neg(_)
            | NativeExpr::MemberAccess { .. }
            | NativeExpr::Pipeline(_)
            | NativeExpr::InlinePipeline(_)
            | NativeExpr::Substitution(_)
            | NativeExpr::VarWithModifier { .. }
            | NativeExpr::ProcessSubst { .. }
            | NativeExpr::ArithmeticExpansion(_)
            | NativeExpr::AnsiCQuote(_)
            | NativeExpr::RawMultiLineString(_)
            | NativeExpr::MultiLineString { .. }
            | NativeExpr::If { .. } => fallback.clone(),
        }
    }
}

fn cover(left: Span, right: Span) -> Span {
    if left.is_detached() {
        return right;
    }
    if right.is_detached() {
        return left;
    }
    match (left.source(), right.source()) {
        (Some(left_source), Some(right_source)) if Arc::ptr_eq(left_source, right_source) => {
            let start = left.offset().min(right.offset());
            let end = (left.offset() + left.len()).max(right.offset() + right.len());
            Span::new(left_source.clone(), SpanRange::new(start, end - start))
        }
        _ => left,
    }
}

fn source_of_statement(statement: &NativeStmt) -> Option<Arc<SourceFile>> {
    match statement {
        NativeStmt::Spanned { span, .. } => span.source().cloned(),
        NativeStmt::And(lhs, rhs) | NativeStmt::Or(lhs, rhs) => {
            source_of_statement(lhs).or_else(|| source_of_statement(rhs))
        }
        NativeStmt::Background(statement) => source_of_statement(statement),
        NativeStmt::Expr(expression) => source_of_expression(expression),
        NativeStmt::Local { expr, .. } => expr.as_ref().and_then(source_of_expression),
        NativeStmt::Let { expr, .. } | NativeStmt::Assign { expr, .. } => {
            source_of_expression(expr)
        }
        NativeStmt::Update { expr, .. } => source_of_expression(expr),
        NativeStmt::FnDef { body, .. }
        | NativeStmt::ReactiveCellEvery { body, .. }
        | NativeStmt::Unsafe { body, .. }
        | NativeStmt::Every { body, .. } => statements_source(body),
        NativeStmt::Match { expr, .. } => source_of_expression(expr),
        NativeStmt::TryCatch {
            try_body,
            catch,
            finally_body,
        } => statements_source(try_body)
            .or_else(|| {
                catch
                    .as_ref()
                    .and_then(|catch| statements_source(&catch.body))
            })
            .or_else(|| {
                finally_body
                    .as_ref()
                    .and_then(|body| statements_source(body))
            }),
        NativeStmt::WithCaps { caps, .. } => caps.iter().find_map(source_of_expression),
        NativeStmt::ReactiveCell { pipeline, .. } => source_of_pipeline(pipeline),
        NativeStmt::Source { path, .. } => source_of_expression(path),
        NativeStmt::PosixBlock { .. } => None,
        NativeStmt::While { condition, .. } => source_of_expression(condition),
        NativeStmt::For { iter, .. } => source_of_expression(iter),
        NativeStmt::Break | NativeStmt::Continue | NativeStmt::Comment(_) => None,
        NativeStmt::Return(expr) => source_of_expression(expr),
        NativeStmt::Exit(code) => code.as_ref().and_then(source_of_expression),
        NativeStmt::On { handler, .. } => match handler {
            NativeOnHandler::Block(body) => statements_source(body),
            NativeOnHandler::FunctionName(_) => None,
        },
    }
}

fn source_of_expression(expression: &NativeExpr) -> Option<Arc<SourceFile>> {
    match expression {
        NativeExpr::Spanned { span, .. } => span.source().cloned(),
        NativeExpr::BinaryOp { span, .. } => span.source().cloned(),
        NativeExpr::Null
        | NativeExpr::Bool(_)
        | NativeExpr::Int(_)
        | NativeExpr::Float(_)
        | NativeExpr::Ident(_)
        | NativeExpr::Range(_)
        | NativeExpr::Variable(_)
        | NativeExpr::AnsiCQuote(_)
        | NativeExpr::RawMultiLineString(_) => None,
        NativeExpr::String(parts) | NativeExpr::MultiLineString { parts } => {
            parts.iter().find_map(source_of_string_part)
        }
        NativeExpr::List(elements) => elements.iter().find_map(source_of_expression),
        NativeExpr::Map(entries) => entries
            .iter()
            .find_map(|(_, value)| source_of_expression(value)),
        NativeExpr::Not(expression) | NativeExpr::Neg(expression) => {
            source_of_expression(expression)
        }
        NativeExpr::MemberAccess { expr, .. } => source_of_expression(expr),
        NativeExpr::Pipeline(pipeline)
        | NativeExpr::InlinePipeline(pipeline)
        | NativeExpr::ProcessSubst { pipeline, .. } => source_of_pipeline(pipeline),
        NativeExpr::Substitution(statements) => statements_source(statements),
        NativeExpr::VarWithModifier { modifier, .. } => source_of_modifier(modifier),
        NativeExpr::ArithmeticExpansion(expression) => source_of_expression(expression),
        NativeExpr::If {
            condition,
            then_body,
            else_body,
        } => source_of_expression(condition)
            .or_else(|| statements_source(then_body))
            .or_else(|| else_body.as_ref().and_then(|body| statements_source(body))),
    }
}

fn source_of_pipeline(pipeline: &NativePipeline) -> Option<Arc<SourceFile>> {
    pipeline.stages.iter().find_map(|stage| match stage {
        NativeStage::CommandCall { span, .. } | NativeStage::Sort { span, .. } => {
            span.source().cloned()
        }
        NativeStage::Filter { condition }
        | NativeStage::Mark { pattern: condition }
        | NativeStage::Limit { amount: condition }
        | NativeStage::Traverse {
            edge_label: condition,
        } => source_of_expression(condition),
        NativeStage::Map { projections } => projections.iter().find_map(source_of_expression),
        NativeStage::Count | NativeStage::BoundaryOperator { .. } => None,
        NativeStage::Write { path, .. } | NativeStage::Read { path } => source_of_expression(path),
        NativeStage::FdRedirect { .. } => None,
        NativeStage::Heredoc { content, .. } | NativeStage::HereString { content } => {
            source_of_expression(content)
        }
    })
}

fn source_of_string_part(part: &StringPart) -> Option<Arc<SourceFile>> {
    match part {
        StringPart::Lit { .. } => None,
        StringPart::Expr { expr, .. } => source_of_expression(expr),
    }
}

fn source_of_modifier(modifier: &ParamModifier) -> Option<Arc<SourceFile>> {
    match modifier {
        ParamModifier::Tail
        | ParamModifier::Head
        | ParamModifier::Root
        | ParamModifier::Ext
        | ParamModifier::Substring { .. }
        | ParamModifier::StringLength
        | ParamModifier::Upper
        | ParamModifier::Lower => None,
        ParamModifier::Default(expression)
        | ParamModifier::AssignDefault(expression)
        | ParamModifier::ErrorIfUnset(expression)
        | ParamModifier::Alternate(expression)
        | ParamModifier::ShortestPrefix(expression)
        | ParamModifier::LongestPrefix(expression)
        | ParamModifier::ShortestSuffix(expression)
        | ParamModifier::LongestSuffix(expression) => source_of_expression(expression),
        ParamModifier::Replace {
            pattern,
            replacement,
            ..
        } => source_of_expression(pattern).or_else(|| source_of_expression(replacement)),
    }
}

fn statements_source(statements: &[NativeStmt]) -> Option<Arc<SourceFile>> {
    statements.iter().find_map(source_of_statement)
}
