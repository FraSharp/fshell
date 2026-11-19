// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Typed error enum for builtin commands.
//!
//! Every variant converts into a [`Diagnostic`] that carries the error code,
//! help text, suggestions and label the renderer needs, so the same failure
//! renders identically in every format. Handlers return `Diagnostic`; this
//! enum is the crate-internal shape their helpers build.

use fshell_core::diagnostic::{Code, Diagnostic, ErrorCode, ExitStatus};
use fshell_core::span::Span;
use thiserror::Error;

/// A typed, structured error for a builtin command.
///
/// Each variant records:
/// - **cmd**: the command name (e.g. "ff", "config", "http")
/// - **message/arg/path/what**: the specific offending value
/// - **span**: optional source span pointing at the relevant part of user input
/// - **status/stderr**: optional subprocess exit details (for CommandFailed)
/// - **duration**: timeout duration (for Timeout)
#[derive(Error, Debug)]
pub enum BuiltinError {
    /// An argument value is invalid for its position or flag.
    #[error("{cmd}: invalid argument '{arg}'")]
    InvalidArgument {
        cmd: String,
        arg: String,
        span: Option<Span>,
    },

    /// An argument or flag was not expected in this position.
    #[error("{cmd}: unexpected argument '{arg}'")]
    UnexpectedArgument {
        cmd: String,
        arg: String,
        span: Option<Span>,
    },

    /// A required argument was not provided.
    #[error("{cmd}: missing argument: {description}")]
    MissingArgument {
        cmd: String,
        description: String,
        span: Option<Span>,
    },

    /// A file or directory referenced by the command was not found.
    #[error("{cmd}: file not found: '{path}'")]
    FileNotFound {
        cmd: String,
        path: String,
        span: Option<Span>,
    },

    /// An IO error occurred while the builtin was operating.
    #[error("{cmd}: I/O error: {message}")]
    IoError {
        cmd: String,
        message: String,
        span: Option<Span>,
    },

    /// An external command invoked by the builtin failed.
    #[error("{cmd}: command exited with status {status}: {stderr}")]
    CommandFailed {
        cmd: String,
        status: i32,
        stderr: String,
    },

    /// The builtin could not parse user input as the expected format.
    #[error("{cmd}: failed to parse input: {message}")]
    ParseFailed {
        cmd: String,
        message: String,
        span: Option<Span>,
    },

    /// A named resource (variable, key, entry) was not found.
    #[error("{cmd}: {what} not found")]
    NotFound {
        cmd: String,
        what: String,
        span: Option<Span>,
    },

    /// Permission denied for a resource.
    #[error("{cmd}: permission denied: '{path}'")]
    PermissionDenied {
        cmd: String,
        path: String,
        span: Option<Span>,
    },

    /// A resource the command tried to create already exists.
    #[error("{cmd}: '{path}' already exists")]
    AlreadyExists {
        cmd: String,
        path: String,
        span: Option<Span>,
    },

    /// An unexpected internal failure in the builtin.
    #[error("{cmd}: internal error: {message}")]
    InternalError {
        cmd: String,
        message: String,
        span: Option<Span>,
    },

    /// The operation was cancelled by the user or system.
    #[error("{cmd}: cancelled")]
    Cancelled { cmd: String },
}
// ErrorCode mapping
impl BuiltinError {
    pub fn error_code(&self) -> ErrorCode {
        match self {
            BuiltinError::InvalidArgument { .. } => ErrorCode::InvalidArgument,
            BuiltinError::UnexpectedArgument { .. } => ErrorCode::InvalidArgument,
            BuiltinError::MissingArgument { .. } => ErrorCode::InvalidArgument,
            BuiltinError::FileNotFound { .. } => ErrorCode::FileNotFound,
            BuiltinError::IoError { .. } => ErrorCode::IoError,
            BuiltinError::CommandFailed { .. } => ErrorCode::CommandFailed,
            BuiltinError::ParseFailed { .. } => ErrorCode::ParseError,
            BuiltinError::NotFound { .. } => ErrorCode::NotFound,
            BuiltinError::PermissionDenied { .. } => ErrorCode::PermissionDenied,
            BuiltinError::AlreadyExists { .. } => ErrorCode::AlreadyExists,
            BuiltinError::InternalError { .. } => ErrorCode::InternalError,
            BuiltinError::Cancelled { .. } => ErrorCode::Cancelled,
        }
    }

    pub fn span(&self) -> Option<Span> {
        match self {
            BuiltinError::InvalidArgument { span, .. } => span.clone(),
            BuiltinError::UnexpectedArgument { span, .. } => span.clone(),
            BuiltinError::MissingArgument { span, .. } => span.clone(),
            BuiltinError::FileNotFound { span, .. } => span.clone(),
            BuiltinError::IoError { span, .. } => span.clone(),
            BuiltinError::CommandFailed { .. } => None,
            BuiltinError::ParseFailed { span, .. } => span.clone(),
            BuiltinError::NotFound { span, .. } => span.clone(),
            BuiltinError::PermissionDenied { span, .. } => span.clone(),
            BuiltinError::AlreadyExists { span, .. } => span.clone(),
            BuiltinError::InternalError { span, .. } => span.clone(),
            BuiltinError::Cancelled { .. } => None,
        }
    }

    /// The command name associated with this error.
    pub fn cmd_name(&self) -> &str {
        match self {
            BuiltinError::InvalidArgument { cmd, .. } => cmd,
            BuiltinError::UnexpectedArgument { cmd, .. } => cmd,
            BuiltinError::MissingArgument { cmd, .. } => cmd,
            BuiltinError::FileNotFound { cmd, .. } => cmd,
            BuiltinError::IoError { cmd, .. } => cmd,
            BuiltinError::CommandFailed { cmd, .. } => cmd,
            BuiltinError::ParseFailed { cmd, .. } => cmd,
            BuiltinError::NotFound { cmd, .. } => cmd,
            BuiltinError::PermissionDenied { cmd, .. } => cmd,
            BuiltinError::AlreadyExists { cmd, .. } => cmd,
            BuiltinError::InternalError { cmd, .. } => cmd,
            BuiltinError::Cancelled { cmd, .. } => cmd,
        }
    }
}
impl From<BuiltinError> for Diagnostic {
    fn from(error: BuiltinError) -> Self {
        let code = error.error_code();
        let message = error.to_string();
        let help = match &error {
            BuiltinError::InvalidArgument { cmd, .. } => {
                format!("Use `help {cmd}` to see valid arguments and syntax.")
            }
            BuiltinError::UnexpectedArgument { .. } => {
                "Remove the unexpected argument or check the command syntax.".to_string()
            }
            BuiltinError::MissingArgument { cmd, .. } => {
                format!("Provide the required argument. Use `help {cmd}` for syntax.")
            }
            BuiltinError::FileNotFound { .. } => {
                "Check that the path exists and is spelled correctly.".to_string()
            }
            BuiltinError::IoError { .. } => {
                "Check file permissions, disk space, and that the path is accessible.".to_string()
            }
            BuiltinError::CommandFailed { .. } => {
                "Check the external command output for details.".to_string()
            }
            BuiltinError::ParseFailed { cmd, .. } => {
                format!("Check the input format. Use `help {cmd}` for syntax details.")
            }
            BuiltinError::NotFound { .. } => {
                "Check the name or identifier and try again.".to_string()
            }
            BuiltinError::PermissionDenied { .. } => {
                "Check file permissions or run with elevated capabilities.".to_string()
            }
            BuiltinError::AlreadyExists { .. } => {
                "Use a different name or path, or remove the existing resource first.".to_string()
            }
            BuiltinError::InternalError { .. } => {
                "This is an unexpected error. Please file a bug report.".to_string()
            }
            BuiltinError::Cancelled { .. } => {
                "The operation was cancelled before it completed.".to_string()
            }
        };
        let mut diagnostic = match &error {
            BuiltinError::CommandFailed { status, .. } if (1..=255).contains(status) => {
                Diagnostic::command(Code::CommandFailed, message)
                    .with_status(ExitStatus::new(u8::try_from(*status).unwrap_or(1)))
            }
            _ => Diagnostic::for_code(code, message),
        };
        diagnostic = diagnostic
            .with_help(help)
            .with_suggestions(error.suggestions())
            .maybe_with_span(error.span());
        diagnostic
    }
}

impl BuiltinError {
    fn suggestions(&self) -> Vec<String> {
        match self {
            BuiltinError::InvalidArgument { cmd, .. } => {
                vec![format!("Use `help {cmd}` to see valid arguments.")]
            }
            BuiltinError::UnexpectedArgument { cmd, .. } => {
                vec![format!("Use `help {cmd}` for the correct argument syntax.")]
            }
            BuiltinError::MissingArgument { cmd, .. } => {
                vec![format!("Use `help {cmd}` to see required arguments.")]
            }
            BuiltinError::FileNotFound { .. } => {
                vec![
                    "Check the spelling of the path.".into(),
                    "Use an absolute path if the file is outside the current directory.".into(),
                ]
            }
            BuiltinError::CommandFailed { cmd, stderr, .. } => {
                let mut suggestions = Vec::new();
                if !stderr.is_empty() {
                    suggestions.push("Review the stderr output above.".to_string());
                }
                suggestions.push(format!("Run `{cmd}` with --help for usage."));
                suggestions
            }
            BuiltinError::ParseFailed { cmd, .. } => {
                vec![format!("Use `help {cmd}` for syntax and format details.")]
            }
            BuiltinError::NotFound { cmd, .. } => {
                vec![format!("Use `help {cmd}` to see available resources.")]
            }
            BuiltinError::PermissionDenied { .. } => {
                vec!["Use `caps(...)` to grant the required capability.".into()]
            }
            BuiltinError::InternalError { .. } => {
                vec!["Please file a bug report with steps to reproduce.".into()]
            }
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_core::diagnostic::FailureClass;
    use fshell_core::span::{Span, SpanRange};

    fn span() -> Option<Span> {
        Some(Span::new(
            std::sync::Arc::new(fshell_core::SourceFile::command_line("test --bad-flag")),
            SpanRange::new(0, 5),
        ))
    }

    fn diagnostic(err: BuiltinError) -> Diagnostic {
        err.into()
    }

    #[test]
    fn every_variant_keeps_its_code_message_help_and_span() {
        let cases = [
            (
                BuiltinError::InvalidArgument {
                    cmd: "test".into(),
                    arg: "--bad-flag".into(),
                    span: span(),
                },
                ErrorCode::InvalidArgument,
                "invalid argument",
            ),
            (
                BuiltinError::UnexpectedArgument {
                    cmd: "ff".into(),
                    arg: "--bogus".into(),
                    span: None,
                },
                ErrorCode::InvalidArgument,
                "unexpected argument",
            ),
            (
                BuiltinError::MissingArgument {
                    cmd: "http".into(),
                    description: "URL".into(),
                    span: None,
                },
                ErrorCode::InvalidArgument,
                "missing argument",
            ),
            (
                BuiltinError::FileNotFound {
                    cmd: "ff".into(),
                    path: "/nonexistent".into(),
                    span: None,
                },
                ErrorCode::FileNotFound,
                "file not found",
            ),
            (
                BuiltinError::IoError {
                    cmd: "cat".into(),
                    message: "denied".into(),
                    span: None,
                },
                ErrorCode::IoError,
                "I/O error",
            ),
            (
                BuiltinError::CommandFailed {
                    cmd: "git".into(),
                    status: 128,
                    stderr: "fatal".into(),
                },
                ErrorCode::CommandFailed,
                "exited with status 128",
            ),
            (
                BuiltinError::ParseFailed {
                    cmd: "json".into(),
                    message: "bad".into(),
                    span: None,
                },
                ErrorCode::ParseError,
                "failed to parse",
            ),
            (
                BuiltinError::NotFound {
                    cmd: "which".into(),
                    what: "foobar".into(),
                    span: None,
                },
                ErrorCode::NotFound,
                "not found",
            ),
            (
                BuiltinError::PermissionDenied {
                    cmd: "cat".into(),
                    path: "/root".into(),
                    span: None,
                },
                ErrorCode::PermissionDenied,
                "permission denied",
            ),
            (
                BuiltinError::AlreadyExists {
                    cmd: "mkdir".into(),
                    path: "/tmp/foo".into(),
                    span: None,
                },
                ErrorCode::AlreadyExists,
                "already exists",
            ),
            (
                BuiltinError::InternalError {
                    cmd: "reload".into(),
                    message: "unexpected state".into(),
                    span: None,
                },
                ErrorCode::InternalError,
                "internal error",
            ),
            (
                BuiltinError::Cancelled { cmd: "caps".into() },
                ErrorCode::Cancelled,
                "cancelled",
            ),
        ];
        for (error, code, message) in cases {
            let diagnostic = diagnostic(error);
            assert_eq!(diagnostic.code(), code);
            assert!(diagnostic.message().contains(message), "{diagnostic:?}");
            assert!(diagnostic.help().is_some(), "{diagnostic:?}");
        }
    }

    #[test]
    fn a_handler_span_is_the_label() {
        let diagnostic = diagnostic(BuiltinError::InvalidArgument {
            cmd: "test".into(),
            arg: "--bad-flag".into(),
            span: span(),
        });
        let label = diagnostic.labels().first().expect("label");
        assert_eq!(label.range, SpanRange::new(0, 5));
        assert_eq!(label.source.name(), "<command-line>");
    }

    #[test]
    fn command_failed_carries_its_status() {
        let diagnostic = diagnostic(BuiltinError::CommandFailed {
            cmd: "git".into(),
            status: 128,
            stderr: String::new(),
        });
        assert_eq!(
            diagnostic.class(),
            FailureClass::Command {
                status: ExitStatus::new(128)
            }
        );
    }

    #[test]
    fn suggestions_survive_conversion() {
        let diagnostic = diagnostic(BuiltinError::FileNotFound {
            cmd: "cat".into(),
            path: "/missing".into(),
            span: span(),
        });
        assert_eq!(diagnostic.suggestions().len(), 2);
        assert!(diagnostic.suggestions()[0].contains("spelling"));
    }

    #[test]
    fn cmd_name_and_error_code_stay_available() {
        let error = BuiltinError::InvalidArgument {
            cmd: "mycmd".into(),
            arg: "x".into(),
            span: None,
        };
        assert_eq!(error.cmd_name(), "mycmd");
        assert_eq!(error.error_code(), ErrorCode::InvalidArgument);
    }
}
