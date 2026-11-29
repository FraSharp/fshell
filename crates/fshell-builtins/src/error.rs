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
/// - **cmd**: the command name (e.g. "ff", "config", "json")
/// - **message/arg/path/what/spec/target**: the specific offending value
/// - **span**: optional source span pointing at the relevant part of user input
/// - **status/stderr**: optional subprocess exit details (for CommandFailed)
/// - **duration**: timeout duration (for Timeout)
#[derive(Error, Debug)]
pub enum BuiltinError {
    /// An argument value is invalid for its position or flag.
    #[error("{cmd}: invalid argument `{arg}`")]
    InvalidArgument {
        cmd: String,
        arg: String,
        span: Option<Span>,
    },

    /// An argument or flag was not expected in this position.
    #[error("{cmd}: unexpected argument `{arg}`")]
    UnexpectedArgument {
        cmd: String,
        arg: String,
        span: Option<Span>,
    },

    /// A signal name or number the shell does not recognise.
    #[error("{cmd}: invalid signal `{spec}`")]
    InvalidSignal {
        cmd: String,
        spec: String,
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
    #[error("{cmd}: {path}: No such file or directory")]
    FileNotFound {
        cmd: String,
        path: String,
        span: Option<Span>,
    },

    /// An IO error occurred while the builtin was operating.
    #[error("{cmd}: {message}")]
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

    /// A process or job that does not exist.
    #[error("{cmd}: no such process or job `{target}`")]
    NoSuchProcessOrJob {
        cmd: String,
        target: String,
        span: Option<Span>,
    },

    /// Permission denied for a resource.
    #[error("{cmd}: {path}: Permission denied")]
    PermissionDenied {
        cmd: String,
        path: String,
        span: Option<Span>,
    },

    /// A resource the command tried to create already exists.
    #[error("{cmd}: {path}: already exists")]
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
            BuiltinError::InvalidSignal { .. } => ErrorCode::InvalidArgument,
            BuiltinError::MissingArgument { .. } => ErrorCode::InvalidArgument,
            BuiltinError::FileNotFound { .. } => ErrorCode::FileNotFound,
            BuiltinError::IoError { .. } => ErrorCode::IoError,
            BuiltinError::CommandFailed { .. } => ErrorCode::CommandFailed,
            BuiltinError::ParseFailed { .. } => ErrorCode::ParseError,
            BuiltinError::NotFound { .. } => ErrorCode::NotFound,
            BuiltinError::NoSuchProcessOrJob { .. } => ErrorCode::NotFound,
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
            BuiltinError::InvalidSignal { span, .. } => span.clone(),
            BuiltinError::MissingArgument { span, .. } => span.clone(),
            BuiltinError::FileNotFound { span, .. } => span.clone(),
            BuiltinError::IoError { span, .. } => span.clone(),
            BuiltinError::CommandFailed { .. } => None,
            BuiltinError::ParseFailed { span, .. } => span.clone(),
            BuiltinError::NotFound { span, .. } => span.clone(),
            BuiltinError::NoSuchProcessOrJob { span, .. } => span.clone(),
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
            BuiltinError::InvalidSignal { cmd, .. } => cmd,
            BuiltinError::MissingArgument { cmd, .. } => cmd,
            BuiltinError::FileNotFound { cmd, .. } => cmd,
            BuiltinError::IoError { cmd, .. } => cmd,
            BuiltinError::CommandFailed { cmd, .. } => cmd,
            BuiltinError::ParseFailed { cmd, .. } => cmd,
            BuiltinError::NotFound { cmd, .. } => cmd,
            BuiltinError::NoSuchProcessOrJob { cmd, .. } => cmd,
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
        // Only an argument mistake has a next step the message does not
        // already say: the command's own usage.
        let help = match &error {
            BuiltinError::InvalidArgument { cmd, .. }
            | BuiltinError::UnexpectedArgument { cmd, .. }
            | BuiltinError::InvalidSignal { cmd, .. }
            | BuiltinError::MissingArgument { cmd, .. } => {
                Some(format!("run `{cmd} --help` for usage"))
            }
            BuiltinError::InternalError { .. } => {
                Some("this is a bug in fsh; please report it".to_string())
            }
            _ => None,
        };
        let mut diagnostic = match &error {
            BuiltinError::CommandFailed { status, .. } if (1..=255).contains(status) => {
                Diagnostic::command(Code::CommandFailed, message)
                    .with_status(ExitStatus::new(u8::try_from(*status).unwrap_or(1)))
            }
            _ => Diagnostic::for_code(code, message),
        };
        if let Some(help) = help {
            diagnostic = diagnostic.with_help(help);
        }
        diagnostic.maybe_with_span(error.span())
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
    fn every_variant_keeps_its_code_and_message_and_only_actionable_help() {
        let cases = [
            (
                BuiltinError::InvalidArgument {
                    cmd: "test".into(),
                    arg: "--bad-flag".into(),
                    span: span(),
                },
                ErrorCode::InvalidArgument,
                "test: invalid argument `--bad-flag`",
                Some("run `test --help` for usage"),
            ),
            (
                BuiltinError::UnexpectedArgument {
                    cmd: "ff".into(),
                    arg: "--bogus".into(),
                    span: None,
                },
                ErrorCode::InvalidArgument,
                "ff: unexpected argument `--bogus`",
                Some("run `ff --help` for usage"),
            ),
            (
                BuiltinError::InvalidSignal {
                    cmd: "kill".into(),
                    spec: "FROB".into(),
                    span: None,
                },
                ErrorCode::InvalidArgument,
                "kill: invalid signal `FROB`",
                Some("run `kill --help` for usage"),
            ),
            (
                BuiltinError::MissingArgument {
                    cmd: "json".into(),
                    description: "FILE".into(),
                    span: None,
                },
                ErrorCode::InvalidArgument,
                "json: missing argument: FILE",
                Some("run `json --help` for usage"),
            ),
            (
                BuiltinError::FileNotFound {
                    cmd: "ff".into(),
                    path: "/nonexistent".into(),
                    span: None,
                },
                ErrorCode::FileNotFound,
                "ff: /nonexistent: No such file or directory",
                None,
            ),
            (
                BuiltinError::IoError {
                    cmd: "cat".into(),
                    message: "denied".into(),
                    span: None,
                },
                ErrorCode::IoError,
                "cat: denied",
                None,
            ),
            (
                BuiltinError::CommandFailed {
                    cmd: "git".into(),
                    status: 128,
                    stderr: "fatal".into(),
                },
                ErrorCode::CommandFailed,
                "git: command exited with status 128: fatal",
                None,
            ),
            (
                BuiltinError::ParseFailed {
                    cmd: "json".into(),
                    message: "bad".into(),
                    span: None,
                },
                ErrorCode::ParseError,
                "json: failed to parse input: bad",
                None,
            ),
            (
                BuiltinError::NotFound {
                    cmd: "which".into(),
                    what: "foobar".into(),
                    span: None,
                },
                ErrorCode::NotFound,
                "which: foobar not found",
                None,
            ),
            (
                BuiltinError::NoSuchProcessOrJob {
                    cmd: "kill".into(),
                    target: "nosuch".into(),
                    span: None,
                },
                ErrorCode::NotFound,
                "kill: no such process or job `nosuch`",
                None,
            ),
            (
                BuiltinError::PermissionDenied {
                    cmd: "cat".into(),
                    path: "/root".into(),
                    span: None,
                },
                ErrorCode::PermissionDenied,
                "cat: /root: Permission denied",
                None,
            ),
            (
                BuiltinError::AlreadyExists {
                    cmd: "mkdir".into(),
                    path: "/tmp/foo".into(),
                    span: None,
                },
                ErrorCode::AlreadyExists,
                "mkdir: /tmp/foo: already exists",
                None,
            ),
            (
                BuiltinError::InternalError {
                    cmd: "reload".into(),
                    message: "unexpected state".into(),
                    span: None,
                },
                ErrorCode::InternalError,
                "reload: internal error: unexpected state",
                Some("this is a bug in fsh; please report it"),
            ),
            (
                BuiltinError::Cancelled { cmd: "caps".into() },
                ErrorCode::Cancelled,
                "caps: cancelled",
                None,
            ),
        ];
        for (error, code, message, help) in cases {
            let diagnostic = diagnostic(error);
            assert_eq!(diagnostic.code(), code);
            assert_eq!(diagnostic.message(), message);
            assert_eq!(diagnostic.help(), help);
            assert!(diagnostic.suggestions().is_empty(), "{diagnostic:?}");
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
