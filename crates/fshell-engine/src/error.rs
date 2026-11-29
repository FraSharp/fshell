// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::diagnostic::{Code, Diagnostic, Label};
use fshell_core::span::{Span, SpanRange};
use std::sync::Arc;
use thiserror::Error;

#[derive(Error, Debug, Clone, PartialEq)]
pub enum EngineError {
    #[error("variable `{name}` is not defined")]
    VariableNotFound { name: String, span: Option<Span> },

    #[error("mismatched types: expected {expected}, found {found}")]
    TypeMismatch {
        expected: String,
        found: String,
        span: Option<Span>,
    },

    #[error("{message}")]
    TypeConstraint { message: String, span: Option<Span> },

    #[error("capability denied: {cmd_name} {action}")]
    CapabilityDenied {
        cmd_name: String,
        /// What was refused, as a predicate of the command: `may not read …`.
        action: String,
        /// The `with caps(...)` argument that would grant it, when one would.
        grant: Option<String>,
        span: Option<Span>,
    },

    #[error("division by zero")]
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

    #[error("mutation not allowed: {message}")]
    MutationNotAllowed { message: String, span: Option<Span> },

    #[error("{parameter}: {message}")]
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

    /// A failure another layer already classified. The diagnostic is the
    /// report itself, so its code, message, help and class reach the user as
    /// they were made rather than as a generic engine failure.
    #[error("{0}")]
    Diagnostic(Diagnostic),

    /// The POSIX parser rejected the input. Its message is already the POSIX
    /// layer's wording, with no debug formatting.
    #[error("{message}")]
    PosixSyntax { message: String, span: Option<Span> },

    /// A cycle was detected in the reactive cell dependency graph.
    #[error("reactive cells depend on each other in a cycle")]
    CycleDetected { span: Option<Span> },

    #[error("no `match` arm matched the value")]
    MatchNonExhaustive { span: Option<Span> },

    #[error("interrupted")]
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
            // The diagnostic locates itself through its own labels.
            EngineError::Diagnostic(_) => None,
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
            EngineError::Diagnostic(_) => {}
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
        let code = match self {
            EngineError::VariableNotFound { .. } => Code::VariableNotFound,
            EngineError::TypeMismatch { .. } => Code::TypeError,
            EngineError::TypeConstraint { .. } => Code::TypeConstraintError,
            EngineError::CapabilityDenied { .. } => Code::CapabilityDenied,
            EngineError::DivisionByZero { .. } => Code::DivisionByZero,
            EngineError::PipelineError { .. } => Code::PipelineError,
            EngineError::PipelinePlan { .. } => Code::PipelinePlan,
            EngineError::NumericOverflow { .. } => Code::NumericOverflow,
            EngineError::UnknownField { .. } => Code::UnknownField,
            EngineError::MutationNotAllowed { .. } => Code::ImmutableVariable,
            EngineError::ParameterExpansion { .. } => Code::ParameterExpansion,
            EngineError::IoError { .. } => Code::IoError,
            EngineError::Generic { .. } => Code::EngineFailure,
            EngineError::Parse(error) => return error.diagnostic(),
            EngineError::Diagnostic(diagnostic) => return diagnostic.clone(),
            EngineError::PosixSyntax { .. } => Code::PosixSyntaxError,
            EngineError::CycleDetected { .. } => Code::CycleDetected,
            EngineError::MatchNonExhaustive { .. } => Code::RuntimeError,
            EngineError::Interrupted { .. } => Code::Cancelled,
        };
        // Help says what to do next; a variant whose message already says
        // everything has none.
        let help = match self {
            EngineError::VariableNotFound { name, .. } => {
                Some(format!("declare it first: `let {name} = <value>`"))
            }
            EngineError::CapabilityDenied {
                grant: Some(grant), ..
            } => Some(format!(
                "grant it for a block with `with caps({grant}) {{ ... }}`, or run without `--strict`"
            )),
            EngineError::PipelinePlan { .. } => Some(
                "a pipeline needs one command per segment, and a redirection needs a command to attach to"
                    .to_string(),
            ),
            EngineError::NumericOverflow { .. } => Some(
                "the result does not fit in a 64-bit integer: use floats, or restructure the arithmetic"
                    .to_string(),
            ),
            EngineError::UnknownField { help, .. } if !help.is_empty() => Some(help.clone()),
            EngineError::MutationNotAllowed { .. } => {
                Some("reactive cells are read-only; mutate them inside an `unsafe` block".to_string())
            }
            // A bad substitution is a syntax defect; there is no parameter
            // for the user to set.
            EngineError::ParameterExpansion { message, .. } if message == "bad substitution" => None,
            EngineError::ParameterExpansion { .. } => Some(
                "set the parameter first, or give a default: `${parameter:-value}`".to_string(),
            ),
            EngineError::CycleDetected { .. } => {
                Some("remove one of the dependencies that close the cycle".to_string())
            }
            EngineError::MatchNonExhaustive { .. } => {
                Some("add a catch-all arm: `_ => ...`".to_string())
            }
            _ => None,
        };
        let mut diagnostic = Diagnostic::engine(code, self.to_string());
        if let Some(help) = help {
            diagnostic = diagnostic.with_help(help);
        }
        if let Some(span) = self.span()
            && let Some(source) = span.source()
        {
            diagnostic = diagnostic.with_label(Label::new(
                Arc::clone(source),
                SpanRange::new(span.offset(), span.len()),
            ));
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
    fn every_variant_keeps_its_code_and_an_unworded_label() {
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
                    action: "may not read `x`".into(),
                    grant: None,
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
            assert_eq!(diagnostic.labels().len(), 1, "{error:?}");
            // The message says what failed; a label repeating it is noise.
            assert_eq!(diagnostic.labels()[0].text, None, "{error:?}");
            assert_eq!(diagnostic.labels()[0].source.name(), "<eval>");
            assert_eq!(diagnostic.labels()[0].range, SpanRange::new(0, 4));
            assert!(!diagnostic.message().contains('\u{2014}'), "{error:?}");
        }
    }

    #[test]
    fn help_says_what_to_do_and_only_when_the_message_does_not() {
        let help = |error: EngineError| error.diagnostic().help().map(str::to_string);
        assert_eq!(
            help(EngineError::VariableNotFound {
                name: "port".into(),
                span: None,
            }),
            Some("declare it first: `let port = <value>`".into())
        );
        assert_eq!(
            help(EngineError::CapabilityDenied {
                cmd_name: "cat".into(),
                action: "may not read `/etc/hosts`".into(),
                grant: Some("\"fs.read:/etc/hosts\"".into()),
                span: None,
            }),
            Some(
                "grant it for a block with `with caps(\"fs.read:/etc/hosts\") { ... }`, or run without `--strict`"
                    .into()
            )
        );
        assert_eq!(help(EngineError::DivisionByZero { span: None }), None);
        assert_eq!(
            help(EngineError::ParameterExpansion {
                parameter: "${}".into(),
                message: "bad substitution".into(),
                span: None,
            }),
            None
        );
        assert_eq!(
            help(EngineError::ParameterExpansion {
                parameter: "x".into(),
                message: "boom".into(),
                span: None,
            }),
            Some("set the parameter first, or give a default: `${parameter:-value}`".into())
        );
        assert_eq!(
            help(EngineError::Generic {
                message: "failed".into(),
                span: None,
            }),
            None
        );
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
