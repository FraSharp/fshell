// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::ShellError;
use fshell_core::Val;
use fshell_core::diagnostic::{ErrorCode, FshDiag};
use fshell_core::val::FxIndexMap;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, Positional, Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_hash::FxBuildHasher;
use fshell_render::{RenderConfig, RenderFormat};
use miette::SourceSpan;
use std::str::FromStr;
use std::sync::Arc;
use ustr::ustr;

pub static EXPLAIN: CommandSpec = CommandSpec {
    name: "explain",
    aliases: &[],
    summary: "Explain errors and error codes",
    description: "Describes the most recent error in this session, the error CODE \
        given, or with `--list` every registered code and its category.",
    signature: Signature {
        flags: &[Flag::switch(
            "list",
            Some('l'),
            Some("list"),
            "List every error code and its category",
        )],
        positionals: &[Positional {
            name: "CODE",
            kind: ValueKind::Text,
            description: "An error code such as FSH-TYPE-001",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "explain",
            explanation: "Why the last command failed.",
        },
        Example {
            input: "explain FSH-IO-001",
            explanation: "What that error code means.",
        },
    ],
    related: &["help"],
    contract: Contract::NONE,
};

pub fn explain_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let opts = env.options.read();
    let color = opts.error_color;
    let config = RenderConfig {
        format: RenderFormat::Explain,
        color,
        is_interactive: false,
    };

    if args.flag("list") {
        let all_codes = [
            ErrorCode::General,
            ErrorCode::ParseError,
            ErrorCode::SyntaxError,
            ErrorCode::UnexpectedEof,
            ErrorCode::ExpectedChar,
            ErrorCode::ExpectedToken,
            ErrorCode::UnclosedQuote,
            ErrorCode::VariableNotFound,
            ErrorCode::FunctionNotFound,
            ErrorCode::ImmutableVariable,
            ErrorCode::TypeError,
            ErrorCode::TypeErrorArgCount,
            ErrorCode::TypeConstraintError,
            ErrorCode::DivisionByZero,
            ErrorCode::NumericOverflow,
            ErrorCode::InvalidNumber,
            ErrorCode::CommandNotFound,
            ErrorCode::RuntimeError,
            ErrorCode::CapabilityDenied,
            ErrorCode::ConditionFalse,
            ErrorCode::CommandFailed,
            ErrorCode::FileNotFound,
            ErrorCode::PermissionDenied,
            ErrorCode::IoError,
            ErrorCode::AlreadyExists,
            ErrorCode::IsDirectory,
            ErrorCode::NotDirectory,
            ErrorCode::NetworkError,
            ErrorCode::Timeout,
            ErrorCode::ConnectionRefused,
            ErrorCode::PipelineError,
            ErrorCode::SortTooManyItems,
            ErrorCode::BrokenPipe,
            ErrorCode::UnknownField,
            ErrorCode::SandboxDenied,
            ErrorCode::SandboxError,
            ErrorCode::BuiltinError,
            ErrorCode::InvalidArgument,
            ErrorCode::MissingArgument,
            ErrorCode::NotFound,
            ErrorCode::Unsupported,
            ErrorCode::LockPoisoned,
            ErrorCode::Cancelled,
            ErrorCode::CycleDetected,
            ErrorCode::LintParseError,
            ErrorCode::LintEmptyStage,
            ErrorCode::LintEmptyPipeline,
            ErrorCode::InternalError,
            ErrorCode::Unimplemented,
        ];

        let list: Vec<Val> = all_codes
            .iter()
            .map(|c| {
                let mut m = FxIndexMap::with_hasher(FxBuildHasher::default());
                m.insert(ustr("code"), Val::String(c.code_str().to_string()));
                m.insert(ustr("name"), Val::String(c.name().to_string()));
                m.insert(ustr("category"), Val::String(c.category().to_string()));
                m.insert(
                    ustr("description"),
                    Val::String(c.default_description().to_string()),
                );
                if let Some(url) = c.docs_url() {
                    m.insert(ustr("docs_url"), Val::String(url));
                }
                Val::Map(m)
            })
            .collect();

        tokio::spawn(async move {
            for record in list {
                if tx
                    .send(PipelinePayload::Data(Arc::new(record)))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        return Ok(());
    }

    if let Some(target_code_str) = args.operand("CODE").map(Val::to_text).as_ref() {
        let code_res = ErrorCode::from_str(target_code_str);
        match code_res {
            Ok(code) => {
                let help = if let Some(url) = code.docs_url() {
                    format!("Refer to the documentation at {url}")
                } else {
                    code.default_description().to_string()
                };
                let diag = FshDiag::from(
                    ShellError::new(code, code.default_description())
                        .with_help(help)
                        .maybe_with_span(span),
                );
                let rendered = fshell_render::render(diag, None, "explain", &config);
                let payload = Arc::new(Val::String(rendered));
                tokio::spawn(async move {
                    let _ = tx.send(PipelinePayload::Data(payload)).await;
                });
                return Ok(());
            }
            Err(_) => {
                return Err(
                    ShellError::invalid_argument("explain", target_code_str, span).with_help(
                        "Provide a valid error code (e.g. FSH-TYPE-001) or run `explain --list`.",
                    ),
                );
            }
        }
    }

    // No args: explain last error
    if let Some(last_err) = env.get_last_error() {
        let rendered = fshell_render::render(last_err, None, "explain", &config);
        let payload = Arc::new(Val::String(rendered));
        tokio::spawn(async move {
            let _ = tx.send(PipelinePayload::Data(payload)).await;
        });
        Ok(())
    } else {
        let msg = "No error has occurred in this session.";
        let payload = Arc::new(Val::String(msg.to_string()));
        tokio::spawn(async move {
            let _ = tx.send(PipelinePayload::Data(payload)).await;
        });
        Ok(())
    }
}
