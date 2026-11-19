// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::diagnostic::{Code, Diagnostic, Label};
use fshell_core::span::{Span, SpanRange};
use std::sync::Arc;
use thiserror::Error;

#[derive(Error, Debug, Clone, PartialEq)]
pub enum EngineError {
    #[error("Variable '{name}' is not defined. Use `let` to declare variables before assignment.")]
    VariableNotFound { name: String, span: Option<Span> },

    #[error("Type mismatch: expected {expected}, found {found}")]
    TypeMismatch {
        expected: String,
        found: String,
        span: Option<Span>,
    },

    #[error("{message}")]
    TypeConstraint { message: String, span: Option<Span> },

    #[error("Capability denied: {cmd_name} requested {action}")]
    CapabilityDenied {
        cmd_name: String,
        action: String,
        span: Option<Span>,
    },

    #[error("Division by zero")]
    DivisionByZero { span: Option<Span> },

    #[error("{message}")]
    PipelineError { message: String, span: Option<Span> },

    #[error("{message}")]
    PipelinePlan { message: String, span: Option<Span> },

    #[error("{message}")]
    NumericOverflow { message: String, span: Option<Span> },

    #[error("no record reaching this stage has a field `{field}`")]
    UnknownField {
        field: String,
        /// What to write instead, and the fields the records carry.
        help: String,
        span: Option<Span>,
    },

    #[error("Mutation not allowed: {message}")]
    MutationNotAllowed { message: String, span: Option<Span> },

    #[error("Parameter expansion failed for {parameter}: {message}")]
    ParameterExpansion {
        parameter: String,
        message: String,
        span: Option<Span>,
    },

    #[error("{message}")]
    IoError { message: String, span: Option<Span> },

    #[error("{message}")]
    Generic { message: String, span: Option<Span> },

    #[error("{0}")]
    Parse(fshell_core::ParseError),

    /// The POSIX parser rejected the input. Its message is already the POSIX
    /// layer's wording, with no debug formatting.
    #[error("{message}")]
    PosixSyntax { message: String, span: Option<Span> },

    /// A cycle was detected in the reactive cell dependency graph.
    #[error("Cycle detected in reactive cell dependencies")]
    CycleDetected { span: Option<Span> },

    #[error("Match expression is non-exhaustive: no pattern matched the value")]
    MatchNonExhaustive { span: Option<Span> },

    #[error("Interrupted by signal")]
    Interrupted { span: Option<Span> },
}

/// The parse error is forwarded transparently, so it carries no source of its
/// own: a report would otherwise render the same message twice, once as the
/// diagnostic and once as its cause.
impl From<fshell_core::ParseError> for EngineError {
    fn from(error: fshell_core::ParseError) -> Self {
        EngineError::Parse(error)
    }
}

impl From<String> for EngineError {
    fn from(message: String) -> Self {
        EngineError::Generic {
            message,
            span: None,
        }
    }
}

impl From<&str> for EngineError {
    fn from(message: &str) -> Self {
        EngineError::Generic {
            message: message.to_string(),
            span: None,
        }
    }
}

impl EngineError {
    pub fn span(&self) -> Option<Span> {
        match self {
            EngineError::VariableNotFound { span, .. } => span.clone(),
            EngineError::TypeMismatch { span, .. } => span.clone(),
            EngineError::TypeConstraint { span, .. } => span.clone(),
            EngineError::CapabilityDenied { span, .. } => span.clone(),
            EngineError::DivisionByZero { span, .. } => span.clone(),
            EngineError::PipelineError { span, .. } => span.clone(),
            EngineError::PipelinePlan { span, .. } => span.clone(),
            EngineError::NumericOverflow { span, .. } => span.clone(),
            EngineError::UnknownField { span, .. } => span.clone(),
            EngineError::MutationNotAllowed { span, .. } => span.clone(),
            EngineError::ParameterExpansion { span, .. } => span.clone(),
            EngineError::IoError { span, .. } => span.clone(),
            EngineError::Generic { span, .. } => span.clone(),
            EngineError::Parse(error) => Some(error.span()),
            EngineError::PosixSyntax { span, .. } => span.clone(),
            EngineError::MatchNonExhaustive { span, .. } => span.clone(),
            EngineError::CycleDetected { span, .. } => span.clone(),
            EngineError::Interrupted { span, .. } => span.clone(),
        }
    }

    pub fn set_span(&mut self, new_span: Span) {
        match self {
            EngineError::VariableNotFound { span, .. } => *span = Some(new_span),
            EngineError::TypeMismatch { span, .. } => *span = Some(new_span),
            EngineError::TypeConstraint { span, .. } => *span = Some(new_span),
            EngineError::CapabilityDenied { span, .. } => *span = Some(new_span),
            EngineError::DivisionByZero { span, .. } => *span = Some(new_span),
            EngineError::PipelineError { span, .. } => *span = Some(new_span),
            EngineError::PipelinePlan { span, .. } => *span = Some(new_span),
            EngineError::NumericOverflow { span, .. } => *span = Some(new_span),
            EngineError::UnknownField { span, .. } => *span = Some(new_span),
            EngineError::MutationNotAllowed { span, .. } => *span = Some(new_span),
            EngineError::ParameterExpansion { span, .. } => *span = Some(new_span),
            EngineError::IoError { span, .. } => *span = Some(new_span),
            EngineError::Generic { span, .. } => *span = Some(new_span),
            EngineError::Parse(_) => {}
            EngineError::PosixSyntax { span, .. } => *span = Some(new_span),
            EngineError::MatchNonExhaustive { span, .. } => *span = Some(new_span),
            EngineError::CycleDetected { span, .. } => *span = Some(new_span),
            EngineError::Interrupted { span, .. } => *span = Some(new_span),
        }
    }

    pub fn contains(&self, pat: &str) -> bool {
        self.to_string().contains(pat)
    }
}

impl EngineError {
    /// Convert to the user-visible diagnostic. The label comes from the
    /// error's own span; without one, or with a detached span, the diagnostic
    /// keeps its code, message and help and simply has no label.
    pub fn diagnostic(&self) -> Diagnostic {
        let (code, label) = match self {
            EngineError::VariableNotFound { .. } => {
                (Code::VariableNotFound, "variable not found here")
            }
            EngineError::TypeMismatch { .. } => (Code::TypeError, "type mismatch here"),
            EngineError::TypeConstraint { .. } => (
                Code::TypeConstraintError,
                "value does not match the declared type",
            ),
            EngineError::CapabilityDenied { .. } => {
                (Code::CapabilityDenied, "permission denied here")
            }
            EngineError::DivisionByZero { .. } => (Code::DivisionByZero, "division by zero here"),
            EngineError::PipelineError { .. } => (Code::PipelineError, "error in pipeline stage"),
            EngineError::PipelinePlan { .. } => {
                (Code::PipelinePlan, "pipeline cannot be planned here")
            }
            EngineError::NumericOverflow { .. } => {
                (Code::NumericOverflow, "arithmetic overflow here")
            }
            EngineError::UnknownField { .. } => {
                (Code::UnknownField, "not a field of these records")
            }
            EngineError::MutationNotAllowed { .. } => {
                (Code::ImmutableVariable, "unauthorized mutation here")
            }
            EngineError::ParameterExpansion { .. } => (
                Code::ParameterExpansion,
                "required parameter is unset or empty",
            ),
            EngineError::IoError { .. } => (Code::IoError, "io error here"),
            EngineError::Generic { .. } => (Code::EngineFailure, "engine failure here"),
            EngineError::Parse(error) => return error.diagnostic(),
            EngineError::PosixSyntax { .. } => (Code::PosixSyntaxError, "syntax error here"),
            EngineError::CycleDetected { .. } => (Code::CycleDetected, "cycle detected here"),
            EngineError::MatchNonExhaustive { .. } => {
                (Code::RuntimeError, "non-exhaustive match here")
            }
            EngineError::Interrupted { .. } => (Code::Cancelled, "interrupted here"),
        };
        let help = match self {
            EngineError::VariableNotFound { name, .. } => format!(
                "Declare with `let {name} = <value>` or check the spelling."
            ),
            EngineError::TypeMismatch { .. } => {
                "Check the types of the values involved; an operator only combines the types it names."
                    .to_string()
            }
            EngineError::TypeConstraint { .. } => {
                "Convert the value to the declared type, or change the annotation.".to_string()
            }
            EngineError::CapabilityDenied { action, .. } => format!(
                "Grant the capability with `with caps({action}) {{ ... }}` or run without --strict."
            ),
            EngineError::DivisionByZero { .. } => {
                "Ensure the divisor is not zero before dividing.".to_string()
            }
            EngineError::PipelineError { .. } => {
                "Check the pipeline arguments and structure.".to_string()
            }
            EngineError::PipelinePlan { .. } => {
                "A pipeline needs one command per segment, and a redirection needs a command to attach to."
                    .to_string()
            }
            EngineError::NumericOverflow { .. } => {
                "The result does not fit in a 64-bit integer; use floats or restructure the arithmetic."
                    .to_string()
            }
            EngineError::UnknownField { help, .. } => help.clone(),
            EngineError::MutationNotAllowed { .. } => {
                "Reactive cells are read-only. Use an `unsafe` block to mutate them.".to_string()
            }
            EngineError::ParameterExpansion { .. } => {
                "Set the parameter before expanding it, or use a default expansion such as `${parameter:-value}`."
                    .to_string()
            }
            EngineError::IoError { .. } => {
                "Check that the file path exists and is accessible.".to_string()
            }
            EngineError::Generic { .. } => {
                "Review the command syntax and parameters.".to_string()
            }
            EngineError::Parse(_) => String::new(),
            EngineError::PosixSyntax { .. } => {
                "Check the POSIX shell syntax at this position.".to_string()
            }
            EngineError::CycleDetected { .. } => {
                "Remove the circular dependency between reactive cells.".to_string()
            }
            EngineError::MatchNonExhaustive { .. } => {
                "Add a catch-all arm (`_ =>`) to handle unmatched values.".to_string()
            }
            EngineError::Interrupted { .. } => {
                "The command was interrupted by Ctrl+C.".to_string()
            }
        };
        let parsed = matches!(self, EngineError::Parse(_));
        let mut diagnostic = Diagnostic::engine(code, self.to_string());
        if !parsed {
            diagnostic = diagnostic.with_help(help);
        }
        if let Some(span) = self.span()
            && let Some(source) = span.source()
        {
            diagnostic = diagnostic.with_label(
                Label::new(
                    Arc::clone(source),
                    SpanRange::new(span.offset(), span.len()),
                )
                .with_text(label),
            );
        }
        diagnostic
    }
}

impl From<EngineError> for Diagnostic {
    fn from(error: EngineError) -> Self {
        error.diagnostic()
    }
}

impl From<&EngineError> for Diagnostic {
    fn from(error: &EngineError) -> Self {
        error.diagnostic()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_core::diagnostic::FailureClass;

    #[test]
    fn every_variant_keeps_its_code_help_and_label() {
        let source = Arc::new(fshell_core::span::SourceFile::eval("echo hi"));
        let span = Some(Span::new(Arc::clone(&source), SpanRange::new(0, 4)));
        let cases = [
            (
                EngineError::VariableNotFound {
                    name: "x".into(),
                    span: span.clone(),
                },
                Code::VariableNotFound,
            ),
            (
                EngineError::TypeMismatch {
                    expected: "Int".into(),
                    found: "String".into(),
                    span: span.clone(),
                },
                Code::TypeError,
            ),
            (
                EngineError::TypeConstraint {
                    message: "wrong".into(),
                    span: span.clone(),
                },
                Code::TypeConstraintError,
            ),
            (
                EngineError::CapabilityDenied {
                    cmd_name: "cat".into(),
                    action: "read".into(),
                    span: span.clone(),
                },
                Code::CapabilityDenied,
            ),
            (
                EngineError::DivisionByZero { span: span.clone() },
                Code::DivisionByZero,
            ),
            (
                EngineError::PipelineError {
                    message: "broken".into(),
                    span: span.clone(),
                },
                Code::PipelineError,
            ),
            (
                EngineError::UnknownField {
                    field: "size".into(),
                    help: "The records carry: name.".into(),
                    span: span.clone(),
                },
                Code::UnknownField,
            ),
            (
                EngineError::MutationNotAllowed {
                    message: "read-only".into(),
                    span: span.clone(),
                },
                Code::ImmutableVariable,
            ),
            (
                EngineError::ParameterExpansion {
                    parameter: "x".into(),
                    message: "unset".into(),
                    span: span.clone(),
                },
                Code::ParameterExpansion,
            ),
            (
                EngineError::IoError {
                    message: "denied".into(),
                    span: span.clone(),
                },
                Code::IoError,
            ),
            (
                EngineError::Generic {
                    message: "failure".into(),
                    span: span.clone(),
                },
                Code::EngineFailure,
            ),
            (
                EngineError::PipelinePlan {
                    message: "no command".into(),
                    span: span.clone(),
                },
                Code::PipelinePlan,
            ),
            (
                EngineError::NumericOverflow {
                    message: "too large".into(),
                    span: span.clone(),
                },
                Code::NumericOverflow,
            ),
            (
                EngineError::CycleDetected { span: span.clone() },
                Code::CycleDetected,
            ),
            (
                EngineError::MatchNonExhaustive { span: span.clone() },
                Code::RuntimeError,
            ),
            (
                EngineError::Interrupted { span: span.clone() },
                Code::Cancelled,
            ),
        ];
        for (error, expected) in cases {
            let diagnostic = error.diagnostic();
            assert_eq!(diagnostic.code(), expected, "{error:?}");
            assert_eq!(diagnostic.class(), FailureClass::Engine, "{error:?}");
            assert!(diagnostic.help().is_some(), "{error:?}");
            assert_eq!(diagnostic.labels().len(), 1, "{error:?}");
            assert_eq!(diagnostic.labels()[0].source.name(), "<eval>");
            assert_eq!(diagnostic.labels()[0].range, SpanRange::new(0, 4));
            assert!(!diagnostic.message().contains('\u{2014}'), "{error:?}");
        }
    }

    #[test]
    fn a_conversion_without_a_source_keeps_everything_but_the_label() {
        let error = EngineError::DivisionByZero {
            span: Some(Span::from((0, 4))),
        };
        let diagnostic = error.diagnostic();
        assert_eq!(diagnostic.code(), Code::DivisionByZero);
        assert!(diagnostic.labels().is_empty());
    }

    #[test]
    fn a_parse_error_converts_through_the_same_path() {
        let source = Arc::new(fshell_core::span::SourceFile::eval("echo 'unterminated"));
        let error = EngineError::Parse(fshell_core::ParseError::SyntaxError {
            message: "expected a value".into(),
            span: Span::new(Arc::clone(&source), SpanRange::new(6, 12)),
        });
        let diagnostic = error.diagnostic();
        assert_eq!(diagnostic.code(), Code::SyntaxError);
        assert_eq!(diagnostic.labels()[0].range, SpanRange::new(6, 12));
    }
}
