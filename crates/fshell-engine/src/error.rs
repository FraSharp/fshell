// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::diagnostic::{DiagnosticExt, ErrorCode, FshDiag};
use miette::{Diagnostic, SourceSpan};
use thiserror::Error;

#[derive(Error, Diagnostic, Debug, Clone, PartialEq)]
pub enum EngineError {
    #[error("Variable '{name}' is not defined. Use `let` to declare variables before assignment.")]
    #[diagnostic(
        code = "FSH-SCOPE-001",
        help("Declare with `let {name} = <value>` or check the spelling.")
    )]
    VariableNotFound {
        name: String,
        #[label("variable not found here")]
        span: Option<SourceSpan>,
    },

    #[error("Type mismatch: expected {expected}, found {found}")]
    #[diagnostic(
        code = "FSH-TYPE-001",
        help(
            "Check the types of the values involved; an operator only combines the types it names."
        )
    )]
    TypeMismatch {
        expected: String,
        found: String,
        #[label("type mismatch here")]
        span: Option<SourceSpan>,
    },

    #[error("{message}")]
    #[diagnostic(
        code = "FSH-TYPE-003",
        help("Convert the value to the declared type, or change the annotation.")
    )]
    TypeConstraint {
        message: String,
        #[label("value does not match the declared type")]
        span: Option<SourceSpan>,
    },

    #[error("Capability denied: {cmd_name} requested {action}")]
    #[diagnostic(
        code = "FSH-EXEC-003",
        help("Grant the capability with `with caps({action}) {{ ... }}` or run without --strict.")
    )]
    CapabilityDenied {
        cmd_name: String,
        action: String,
        #[label("permission denied here")]
        span: Option<SourceSpan>,
    },

    #[error("Division by zero")]
    #[diagnostic(
        code = "FSH-MATH-001",
        help("Ensure the divisor is not zero before dividing.")
    )]
    DivisionByZero {
        #[label("division by zero here")]
        span: Option<SourceSpan>,
    },

    #[error("{message}")]
    #[diagnostic(
        code = "FSH-PIPE-001",
        help("Check the pipeline arguments and structure.")
    )]
    PipelineError {
        message: String,
        #[label("error in pipeline stage")]
        span: Option<SourceSpan>,
    },

    #[error("no record reaching this stage has a field `{field}`")]
    #[diagnostic(code = "FSH-PIPE-004")]
    UnknownField {
        field: String,
        /// What to write instead, and the fields the records carry.
        #[help]
        help: String,
        #[label("not a field of these records")]
        span: Option<SourceSpan>,
    },

    #[error("Mutation not allowed: {message}")]
    #[diagnostic(
        code = "FSH-SCOPE-003",
        help("Reactive cells are read-only. Use an `unsafe` block to mutate them.")
    )]
    MutationNotAllowed {
        message: String,
        #[label("unauthorized mutation here")]
        span: Option<SourceSpan>,
    },

    #[error("Parameter expansion failed for {parameter}: {message}")]
    #[diagnostic(
        code = "FSH-SHELL-001",
        help(
            "Set the parameter before expanding it, or use a default expansion such as `${{parameter:-value}}`."
        )
    )]
    ParameterExpansion {
        parameter: String,
        message: String,
        #[label("required parameter is unset or empty")]
        span: Option<SourceSpan>,
    },

    #[error("{message}")]
    #[diagnostic(
        code = "FSH-IO-003",
        help("Check that the file path exists and is accessible.")
    )]
    IoError {
        message: String,
        #[label("io error here")]
        span: Option<SourceSpan>,
    },

    #[error("{message}")]
    #[diagnostic(
        code = "FSH-GEN-001",
        help("Review the command syntax and parameters.")
    )]
    Generic {
        message: String,
        #[label("error here")]
        span: Option<SourceSpan>,
    },

    #[error("{0}")]
    #[diagnostic(transparent)]
    Parse(fshell_core::ParseError),

    /// A cycle was detected in the reactive cell dependency graph.
    #[error("Cycle detected in reactive cell dependencies")]
    #[diagnostic(
        code = "FSH-RT-003",
        help("Remove the circular dependency between reactive cells.")
    )]
    CycleDetected {
        #[label("cycle detected here")]
        span: Option<SourceSpan>,
    },

    #[error("Match expression is non-exhaustive — no pattern matched the value")]
    #[diagnostic(
        code = "FSH-EXEC-002",
        help("Add a catch-all arm (`_ =>`) to handle unmatched values.")
    )]
    MatchNonExhaustive {
        #[label("non-exhaustive match here")]
        span: Option<SourceSpan>,
    },

    #[error("Interrupted by signal")]
    #[diagnostic(code = "FSH-RT-002", help("The command was interrupted by Ctrl+C."))]
    Interrupted {
        #[label("interrupted here")]
        span: Option<SourceSpan>,
    },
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

impl From<EngineError> for String {
    fn from(err: EngineError) -> Self {
        err.to_string()
    }
}

impl EngineError {
    pub fn span(&self) -> Option<SourceSpan> {
        match self {
            EngineError::VariableNotFound { span, .. } => *span,
            EngineError::TypeMismatch { span, .. } => *span,
            EngineError::TypeConstraint { span, .. } => *span,
            EngineError::CapabilityDenied { span, .. } => *span,
            EngineError::DivisionByZero { span, .. } => *span,
            EngineError::PipelineError { span, .. } => *span,
            EngineError::UnknownField { span, .. } => *span,
            EngineError::MutationNotAllowed { span, .. } => *span,
            EngineError::ParameterExpansion { span, .. } => *span,
            EngineError::IoError { span, .. } => *span,
            EngineError::Generic { span, .. } => *span,
            EngineError::Parse(_) => None,
            EngineError::MatchNonExhaustive { span, .. } => *span,
            EngineError::CycleDetected { span, .. } => *span,
            EngineError::Interrupted { span, .. } => *span,
        }
    }

    pub fn set_span(&mut self, new_span: SourceSpan) {
        match self {
            EngineError::VariableNotFound { span, .. } => *span = Some(new_span),
            EngineError::TypeMismatch { span, .. } => *span = Some(new_span),
            EngineError::TypeConstraint { span, .. } => *span = Some(new_span),
            EngineError::CapabilityDenied { span, .. } => *span = Some(new_span),
            EngineError::DivisionByZero { span, .. } => *span = Some(new_span),
            EngineError::PipelineError { span, .. } => *span = Some(new_span),
            EngineError::UnknownField { span, .. } => *span = Some(new_span),
            EngineError::MutationNotAllowed { span, .. } => *span = Some(new_span),
            EngineError::ParameterExpansion { span, .. } => *span = Some(new_span),
            EngineError::IoError { span, .. } => *span = Some(new_span),
            EngineError::Generic { span, .. } => *span = Some(new_span),
            EngineError::Parse(_) => {}
            EngineError::MatchNonExhaustive { span, .. } => *span = Some(new_span),
            EngineError::CycleDetected { span, .. } => *span = Some(new_span),
            EngineError::Interrupted { span, .. } => *span = Some(new_span),
        }
    }

    pub fn contains(&self, pat: &str) -> bool {
        self.to_string().contains(pat)
    }
}

impl DiagnosticExt for EngineError {
    fn category(&self) -> &'static str {
        match self {
            EngineError::VariableNotFound { .. } => "scope",
            EngineError::TypeMismatch { .. } | EngineError::TypeConstraint { .. } => "types",
            EngineError::CapabilityDenied { .. } => "security",
            EngineError::DivisionByZero { .. } => "arithmetic",
            EngineError::PipelineError { .. } | EngineError::UnknownField { .. } => "pipeline",
            EngineError::MutationNotAllowed { .. } => "security",
            EngineError::ParameterExpansion { .. } => "shell",
            EngineError::IoError { .. } => "io",
            EngineError::Generic { .. } => "general",
            EngineError::Parse(p) => p.category(),
            EngineError::MatchNonExhaustive { .. } => "pattern",
            EngineError::CycleDetected { .. } => "reactive",
            EngineError::Interrupted { .. } => "runtime",
        }
    }

    fn code_enum(&self) -> Option<ErrorCode> {
        match self {
            EngineError::VariableNotFound { .. } => Some(ErrorCode::VariableNotFound),
            EngineError::TypeMismatch { .. } => Some(ErrorCode::TypeError),
            EngineError::TypeConstraint { .. } => Some(ErrorCode::TypeConstraintError),
            EngineError::CapabilityDenied { .. } => Some(ErrorCode::CapabilityDenied),
            EngineError::DivisionByZero { .. } => Some(ErrorCode::DivisionByZero),
            EngineError::PipelineError { .. } => Some(ErrorCode::PipelineError),
            EngineError::UnknownField { .. } => Some(ErrorCode::UnknownField),
            EngineError::MutationNotAllowed { .. } => Some(ErrorCode::ImmutableVariable),
            EngineError::ParameterExpansion { .. } => Some(ErrorCode::ParameterExpansion),
            EngineError::IoError { .. } => Some(ErrorCode::IoError),
            EngineError::Generic { .. } => Some(ErrorCode::General),
            EngineError::Parse(p) => p.code_enum(),
            EngineError::MatchNonExhaustive { .. } => Some(ErrorCode::RuntimeError),
            EngineError::CycleDetected { .. } => Some(ErrorCode::CycleDetected),
            EngineError::Interrupted { .. } => Some(ErrorCode::Cancelled),
        }
    }

    fn fix(&self) -> Option<String> {
        match self {
            EngineError::VariableNotFound { name, .. } => Some(format!("let {name} = <value>")),
            EngineError::DivisionByZero { .. } => Some("ensure divisor != 0".into()),
            EngineError::MatchNonExhaustive { .. } => Some("_ => <default_value>".into()),
            _ => None,
        }
    }

    fn suggestions(&self) -> Vec<String> {
        match self {
            EngineError::VariableNotFound { name, .. } => {
                vec![format!(
                    "Declare with `let {name} = <value>` or check the spelling."
                )]
            }
            EngineError::CapabilityDenied { action, .. } => {
                vec![format!(
                    "Wrap with `with caps({action}) {{ ... }}` or run without --strict."
                )]
            }
            EngineError::DivisionByZero { .. } => {
                vec!["Check the divisor before dividing.".into()]
            }
            _ => Vec::new(),
        }
    }
}

impl From<EngineError> for FshDiag {
    fn from(err: EngineError) -> Self {
        FshDiag::new(err)
    }
}
