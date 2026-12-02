// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Lower the brush POSIX AST into the shared IR.
//!
//! Every brush enum is matched exhaustively. The lowering keeps source spans
//! from the brush AST, re-parses words with brush's word parser so quoting and
//! expansion semantics survive, and turns arithmetic bodies into a structured
//! tree unless an expansion defers them to run time.

mod arith;
mod redir;
mod test_expr;
mod word;

use std::fmt;
use std::sync::Arc;

use brush_parser::ast;
use brush_parser::ast::SourceLocation;
use brush_parser::{Parser, SourceSpan};
use fshell_core::{SourceFile, Span, SpanRange};
use fshell_ir::{
    AndOr, AndOrOp, Argument, AssignValue, Assignment, CaseArm, CaseTerminator, Command, Condition,
    ElseClause, Expr, ForIter, Pipeline, Program, SimpleCommand, Stage, Stmt,
};

use word::WordMode;

pub(crate) use crate::parser::posix_parser_options;

/// A construct the POSIX frontend accepted but the lowerer cannot represent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LowerError {
    /// A nested word, command substitution or arithmetic body does not parse.
    Syntax { message: String, span: Span },
    /// A brush AST shape has no IR node.
    Unsupported { message: String, span: Span },
}

impl LowerError {
    pub(super) fn syntax(message: impl Into<String>, span: &Span) -> Self {
        Self::Syntax {
            message: message.into(),
            span: span.clone(),
        }
    }

    pub(super) fn unsupported(message: impl Into<String>, span: &Span) -> Self {
        Self::Unsupported {
            message: message.into(),
            span: span.clone(),
        }
    }

    /// The source range the error belongs to.
    pub fn span(&self) -> &Span {
        match self {
            Self::Syntax { span, .. } | Self::Unsupported { span, .. } => span,
        }
    }

    /// The reason lowering failed.
    pub fn message(&self) -> &str {
        match self {
            Self::Syntax { message, .. } | Self::Unsupported { message, .. } => message,
        }
    }
}

impl fmt::Display for LowerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message())
    }
}

impl std::error::Error for LowerError {}

/// Lower a parsed POSIX program into the shared IR.
pub fn program(program: &ast::Program, source: Arc<SourceFile>) -> Result<Program, LowerError> {
    Lowerer::new(source).program(program)
}

/// Lower a script returned by [`crate::parse_posix_script`].
pub fn script(
    script: &crate::ParsedScript,
    source: Arc<SourceFile>,
) -> Result<Program, LowerError> {
    program(&script.program, source)
}

struct Lowerer {
    source: Arc<SourceFile>,
    text: String,
    char_offsets: Vec<usize>,
}

impl Lowerer {
    fn new(source: Arc<SourceFile>) -> Self {
        let text = source.source_text().to_string();
        let mut char_offsets: Vec<usize> = text.char_indices().map(|(offset, _)| offset).collect();
        char_offsets.push(text.len());
        Self {
            source,
            text,
            char_offsets,
        }
    }

    fn program(&self, program: &ast::Program) -> Result<Program, LowerError> {
        let fallback = self.root_span();
        let mut items = Vec::new();
        for list in &program.complete_commands {
            items.extend(self.statements(list, &fallback)?);
        }
        Ok(Program {
            source: self.source.clone(),
            items,
        })
    }

    fn root_span(&self) -> Span {
        Span::new(
            self.source.clone(),
            SpanRange::new(0, self.source.source_text().len()),
        )
    }

    fn char_span(&self, start: usize, end: usize) -> Span {
        let start = self
            .char_offsets
            .get(start)
            .copied()
            .unwrap_or(self.text.len());
        let end = self
            .char_offsets
            .get(end)
            .copied()
            .unwrap_or(self.text.len());
        Span::new(
            self.source.clone(),
            SpanRange::new(start, end.saturating_sub(start)),
        )
    }

    fn span(&self, span: &SourceSpan) -> Span {
        self.char_span(span.start.index, span.end.index)
    }

    fn node_span(&self, node: &impl SourceLocation, fallback: &Span) -> Span {
        node.location()
            .map_or_else(|| fallback.clone(), |span| self.span(&span))
    }

    fn statements(
        &self,
        list: &ast::CompoundList,
        fallback: &Span,
    ) -> Result<Vec<Stmt>, LowerError> {
        let mut statements = Vec::new();
        for item in &list.0 {
            let span = self.node_span(item, fallback);
            let statement = self.and_or(&item.0, &span)?;
            statements.push(match item.1 {
                ast::SeparatorOperator::Sequence => statement,
                ast::SeparatorOperator::Async => Stmt::Background(Box::new(statement), span),
            });
        }
        Ok(statements)
    }

    fn and_or(&self, list: &ast::AndOrList, fallback: &Span) -> Result<Stmt, LowerError> {
        let span = self.node_span(list, fallback);
        let first = self.pipeline(&list.first, &span)?;
        if list.additional.is_empty() {
            return Ok(first);
        }
        let mut rest = Vec::new();
        for item in &list.additional {
            rest.push(match item {
                ast::AndOr::And(pipeline) => AndOr {
                    op: AndOrOp::And,
                    stmt: Box::new(self.pipeline(pipeline, &span)?),
                },
                ast::AndOr::Or(pipeline) => AndOr {
                    op: AndOrOp::Or,
                    stmt: Box::new(self.pipeline(pipeline, &span)?),
                },
            });
        }
        Ok(Stmt::AndOr {
            first: Box::new(first),
            rest,
            span,
        })
    }

    fn pipeline(&self, pipeline: &ast::Pipeline, fallback: &Span) -> Result<Stmt, LowerError> {
        let span = self.node_span(pipeline, fallback);
        let mut stages = Vec::new();
        for command in &pipeline.seq {
            stages.push(self.stage(command, &span)?);
        }
        Ok(Stmt::Pipeline(Pipeline {
            timed: pipeline.timed.as_ref().map(|timed| match timed {
                ast::PipelineTimed::Timed(_) => fshell_ir::Timed::Default,
                ast::PipelineTimed::TimedWithPosixOutput(_) => fshell_ir::Timed::Posix,
            }),
            negated: pipeline.bang,
            stages,
            span,
        }))
    }

    fn stage(&self, command: &ast::Command, fallback: &Span) -> Result<Stage, LowerError> {
        let span = self.node_span(command, fallback);
        match command {
            ast::Command::Simple(simple) => self.simple_command(simple, &span),
            ast::Command::Compound(compound, redirects) => Ok(Stage {
                command: Some(Command::Compound(Box::new(self.compound(compound, &span)?))),
                redirects: match redirects {
                    Some(list) => self.redirects(list, &span)?,
                    None => Vec::new(),
                },
                span,
            }),
            ast::Command::Function(function) => Ok(Stage {
                command: Some(Command::Compound(Box::new(self.function(function, &span)?))),
                redirects: Vec::new(),
                span,
            }),
            ast::Command::ExtendedTest(test, redirects) => {
                let test_span = self.node_span(test, &span);
                Ok(Stage {
                    command: Some(Command::Compound(Box::new(Stmt::Test {
                        expr: self.test_expr(&test.expr, &test_span)?,
                        span: test_span,
                    }))),
                    redirects: match redirects {
                        Some(list) => self.redirects(list, &span)?,
                        None => Vec::new(),
                    },
                    span,
                })
            }
        }
    }

    fn simple_command(
        &self,
        simple: &ast::SimpleCommand,
        span: &Span,
    ) -> Result<Stage, LowerError> {
        let mut assignments = Vec::new();
        let mut args = Vec::new();
        let mut redirects = Vec::new();

        if let Some(prefix) = &simple.prefix {
            for item in &prefix.0 {
                match item {
                    ast::CommandPrefixOrSuffixItem::IoRedirect(redirect) => {
                        redirects.push(self.redirect(redirect, span)?);
                    }
                    ast::CommandPrefixOrSuffixItem::AssignmentWord(assignment, _) => {
                        assignments.push(self.assignment(assignment, span)?);
                    }
                    ast::CommandPrefixOrSuffixItem::Word(word) => {
                        args.push(Argument::Word(Expr::Word(self.word(
                            word,
                            span,
                            WordMode::Command,
                        )?)));
                    }
                    ast::CommandPrefixOrSuffixItem::ProcessSubstitution(kind, subshell) => {
                        args.push(Argument::Word(Expr::Word(
                            self.process_substitution(kind, subshell, span)?,
                        )));
                    }
                }
            }
        }

        let name = simple
            .word_or_name
            .as_ref()
            .map(|word| self.word(word, span, WordMode::Command))
            .transpose()?;

        if let Some(suffix) = &simple.suffix {
            for item in &suffix.0 {
                match item {
                    ast::CommandPrefixOrSuffixItem::IoRedirect(redirect) => {
                        redirects.push(self.redirect(redirect, span)?);
                    }
                    ast::CommandPrefixOrSuffixItem::AssignmentWord(assignment, _) => {
                        args.push(Argument::Assignment(self.assignment(assignment, span)?));
                    }
                    ast::CommandPrefixOrSuffixItem::Word(word) => {
                        args.push(Argument::Word(Expr::Word(self.word(
                            word,
                            span,
                            WordMode::Command,
                        )?)));
                    }
                    ast::CommandPrefixOrSuffixItem::ProcessSubstitution(kind, subshell) => {
                        args.push(Argument::Word(Expr::Word(
                            self.process_substitution(kind, subshell, span)?,
                        )));
                    }
                }
            }
        }

        let command = if assignments.is_empty() && name.is_none() && args.is_empty() {
            None
        } else {
            Some(Command::Simple(SimpleCommand {
                assignments,
                name,
                args,
                span: span.clone(),
            }))
        };

        Ok(Stage {
            command,
            redirects,
            span: span.clone(),
        })
    }

    fn assignment(
        &self,
        assignment: &ast::Assignment,
        fallback: &Span,
    ) -> Result<Assignment, LowerError> {
        let span = self.node_span(assignment, fallback);
        let target = match &assignment.name {
            ast::AssignmentName::VariableName(name) => {
                fshell_ir::AssignmentTarget::Variable(name.clone())
            }
            ast::AssignmentName::ArrayElementName(name, index) => {
                fshell_ir::AssignmentTarget::Element {
                    name: name.clone(),
                    index: self.word_text(index, None, &span, WordMode::Index)?,
                }
            }
        };
        let value = match &assignment.value {
            ast::AssignmentValue::Scalar(word) => {
                AssignValue::Scalar(self.word(word, &span, WordMode::Assignment)?)
            }
            ast::AssignmentValue::Array(elements) => {
                let mut values = Vec::new();
                for (key, value) in elements {
                    values.push(fshell_ir::ArrayElement {
                        key: key
                            .as_ref()
                            .map(|key| self.word(key, &span, WordMode::Index))
                            .transpose()?,
                        value: self.word(value, &span, WordMode::Assignment)?,
                    });
                }
                AssignValue::Array(values)
            }
        };
        Ok(Assignment {
            target,
            value,
            append: assignment.append,
            span,
        })
    }

    fn compound(
        &self,
        compound: &ast::CompoundCommand,
        fallback: &Span,
    ) -> Result<Stmt, LowerError> {
        let span = self.node_span(compound, fallback);
        match compound {
            ast::CompoundCommand::Arithmetic(command) => Ok(Stmt::Arith {
                expr: self.arithmetic(&command.expr, &span)?,
                span,
            }),
            ast::CompoundCommand::ArithmeticForClause(command) => Ok(Stmt::ArithFor {
                init: command
                    .initializer
                    .as_ref()
                    .map(|expression| self.arithmetic(expression, &span))
                    .transpose()?,
                cond: command
                    .condition
                    .as_ref()
                    .map(|expression| self.arithmetic(expression, &span))
                    .transpose()?,
                update: command
                    .updater
                    .as_ref()
                    .map(|expression| self.arithmetic(expression, &span))
                    .transpose()?,
                body: self.statements(&command.body.list, &span)?,
                span,
            }),
            ast::CompoundCommand::BraceGroup(group) => Ok(Stmt::Group {
                body: self.statements(&group.list, &span)?,
                span,
            }),
            ast::CompoundCommand::Subshell(subshell) => Ok(Stmt::Subshell {
                body: self.statements(&subshell.list, &span)?,
                span,
            }),
            ast::CompoundCommand::ForClause(command) => {
                let iter = match &command.values {
                    Some(words) => {
                        let mut values = Vec::new();
                        for word in words {
                            values.push(self.word(word, &span, WordMode::Command)?);
                        }
                        ForIter::Words(values)
                    }
                    None => ForIter::Positional,
                };
                Ok(Stmt::For {
                    var: command.variable_name.clone(),
                    iter,
                    body: self.statements(&command.body.list, &span)?,
                    span,
                })
            }
            ast::CompoundCommand::CaseClause(command) => {
                let mut arms = Vec::new();
                for item in &command.cases {
                    arms.push(self.case_arm(item, &span)?);
                }
                Ok(Stmt::Case {
                    subject: self.word(&command.value, &span, WordMode::CaseSubject)?,
                    arms,
                    span,
                })
            }
            ast::CompoundCommand::IfClause(command) => {
                let mut elses = Vec::new();
                if let Some(clauses) = &command.elses {
                    for clause in clauses {
                        elses.push(self.else_clause(clause, &span)?);
                    }
                }
                Ok(Stmt::If {
                    cond: Condition::Status(self.statements(&command.condition, &span)?),
                    then_body: self.statements(&command.then, &span)?,
                    elses,
                    span,
                })
            }
            ast::CompoundCommand::WhileClause(command) => Ok(Stmt::While {
                cond: Condition::Status(self.statements(&command.0, &span)?),
                body: self.statements(&command.1.list, &span)?,
                span,
            }),
            ast::CompoundCommand::UntilClause(command) => Ok(Stmt::Until {
                cond: Condition::Status(self.statements(&command.0, &span)?),
                body: self.statements(&command.1.list, &span)?,
                span,
            }),
            ast::CompoundCommand::Coprocess(command) => {
                let body = self.stage(&command.body, &span)?;
                let body_command = body.command.unwrap_or_else(|| {
                    Command::Simple(SimpleCommand {
                        assignments: Vec::new(),
                        name: None,
                        args: Vec::new(),
                        span: span.clone(),
                    })
                });
                Ok(Stmt::Coprocess {
                    name: command
                        .name
                        .as_ref()
                        .map(|name| self.word(name, &span, WordMode::Command))
                        .transpose()?,
                    body: Box::new(body_command),
                    redirects: body.redirects,
                    span,
                })
            }
        }
    }

    fn case_arm(&self, item: &ast::CaseItem, fallback: &Span) -> Result<CaseArm, LowerError> {
        let span = self.node_span(item, fallback);
        let mut patterns = Vec::new();
        for pattern in &item.patterns {
            patterns.push(self.word(pattern, &span, WordMode::Pattern)?);
        }
        let body = match &item.cmd {
            Some(list) => self.statements(list, &span)?,
            None => Vec::new(),
        };
        Ok(CaseArm {
            patterns,
            body,
            terminator: match item.post_action {
                ast::CaseItemPostAction::ExitCase => CaseTerminator::Break,
                ast::CaseItemPostAction::UnconditionallyExecuteNextCaseItem => {
                    CaseTerminator::FallThrough
                }
                ast::CaseItemPostAction::ContinueEvaluatingCases => CaseTerminator::Continue,
            },
            span,
        })
    }

    fn else_clause(
        &self,
        clause: &ast::ElseClause,
        fallback: &Span,
    ) -> Result<ElseClause, LowerError> {
        let mut span = self.node_span(&clause.body, fallback);
        if let Some(condition) = &clause.condition {
            let condition_span = self.node_span(condition, fallback);
            span = self.between(&condition_span, &span);
        }
        let cond = match &clause.condition {
            Some(condition) => Some(Condition::Status(self.statements(condition, &span)?)),
            None => None,
        };
        Ok(ElseClause {
            cond,
            body: self.statements(&clause.body, &span)?,
            span,
        })
    }

    fn between(&self, start: &Span, end: &Span) -> Span {
        let Some(start_source) = start.source() else {
            return start.clone();
        };
        let Some(end_source) = end.source() else {
            return start.clone();
        };
        if !Arc::ptr_eq(start_source, end_source) {
            return start.clone();
        }
        let begin = start.offset();
        let finish = end.offset() + end.len();
        Span::new(
            self.source.clone(),
            SpanRange::new(begin, finish.saturating_sub(begin)),
        )
    }

    fn function(
        &self,
        function: &ast::FunctionDefinition,
        fallback: &Span,
    ) -> Result<Stmt, LowerError> {
        let span = self.node_span(function, fallback);
        let redirects = match &function.body.1 {
            Some(list) => self.redirects(list, &span)?,
            None => Vec::new(),
        };
        Ok(Stmt::FnDef {
            name: function.fname.value.clone(),
            params: Vec::new(),
            ret_type: None,
            body: Box::new(self.compound(&function.body.0, &span)?),
            redirects,
            span,
        })
    }

    fn arithmetic(
        &self,
        expression: &ast::UnexpandedArithmeticExpr,
        span: &Span,
    ) -> Result<fshell_ir::Arith, LowerError> {
        arith::lower(self, &expression.value, span)
    }

    fn process_substitution(
        &self,
        kind: &ast::ProcessSubstitutionKind,
        subshell: &ast::SubshellCommand,
        fallback: &Span,
    ) -> Result<fshell_ir::Word, LowerError> {
        let span = self.node_span(subshell, fallback);
        let expression = Expr::ProcSub {
            direction: direction(kind),
            body: self.statements(&subshell.list, fallback)?,
            span: span.clone(),
        };
        Ok(self.word_with_expression(expression, span))
    }

    fn command_substitution(&self, command: &str, span: &Span) -> Result<Vec<Stmt>, LowerError> {
        let source = Arc::new(SourceFile::child(command.to_string()));
        let lowerer = Self::new(source);
        let options = posix_parser_options();
        let mut parser = Parser::new(std::io::Cursor::new(command.as_bytes()), &options);
        let program = parser
            .parse_program()
            .map_err(|error| LowerError::syntax(error.to_string(), span))?;
        lowerer.program(&program).map(|program| program.items)
    }
}

fn direction(kind: &ast::ProcessSubstitutionKind) -> fshell_core::ProcessSubstDirection {
    match kind {
        ast::ProcessSubstitutionKind::Read => fshell_core::ProcessSubstDirection::Input,
        ast::ProcessSubstitutionKind::Write => fshell_core::ProcessSubstDirection::Output,
    }
}
