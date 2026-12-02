// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::{Code, RetiredCode};
use fshell_core::span::Span;
use fshell_core::val::FxIndexMap;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, Positional, Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_render::{Destination, RenderFormat, RenderSettings, Sink};
use fxhash::FxBuildHasher;
use std::str::FromStr;
use std::sync::Arc;
use ustr::ustr;

pub static EXPLAIN: CommandSpec = CommandSpec {
    name: "explain",
    aliases: &[],
    summary: "Explain errors and error codes",
    description: "Describes the most recent error in this session, the error CODE \
        given, or with `--list` every registered code and its category.",
    notes: include_str!("../notes/explain.md"),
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

/// The code's metadata as one record, so a pipeline can filter and sort the
/// table.
fn code_record(info: &fshell_core::diagnostic::CodeInfo) -> Val {
    let mut record = FxIndexMap::with_hasher(FxBuildHasher::default());
    record.insert(ustr("code"), Val::String(info.id.to_string()));
    record.insert(ustr("name"), Val::String(info.name.to_string()));
    record.insert(ustr("category"), Val::String(info.category.to_string()));
    record.insert(
        ustr("severity"),
        Val::String(info.default_severity.as_str().to_string()),
    );
    record.insert(
        ustr("class"),
        Val::String(info.default_class.as_str().to_string()),
    );
    record.insert(
        ustr("status"),
        match info.default_class.status() {
            Some(status) => Val::Int(i64::from(status.get())),
            None => Val::Null,
        },
    );
    record.insert(
        ustr("description"),
        Val::String(info.description.to_string()),
    );
    record.insert(
        ustr("aliases"),
        Val::List(
            info.aliases
                .iter()
                .map(|alias| Val::String((*alias).to_string()))
                .collect(),
        ),
    );
    record.insert(
        ustr("related"),
        Val::List(
            info.related
                .iter()
                .map(|code| Val::String(code.code_str().to_string()))
                .collect(),
        ),
    );
    record.insert(ustr("docs_url"), Val::String(info.code.docs_url()));
    Val::Map(record)
}

/// Send one already-computed value downstream. A closed downstream stage is
/// not this builtin's failure.
async fn emit(tx: &PipeSender, value: Val) {
    let _ = tx.send(PipelinePayload::Data(Arc::new(value))).await;
}

pub async fn explain_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let sink = Sink::new(
        Destination::Buffer,
        RenderSettings {
            format: RenderFormat::Explain,
            ..env.render_settings()
        },
    );

    if args.flag("list") {
        for code in fshell_core::diagnostic::ALL {
            emit(&tx, code_record(code.info())).await;
        }
        return Ok(());
    }

    if let Some(target) = args.operand("CODE").map(Val::to_text) {
        let target = target.trim();
        if let Ok(code) = Code::from_str(target) {
            // The occurrence of the code the user asked about, when it is the
            // one the session last failed with.
            let last = env
                .get_last_error()
                .filter(|diagnostic| diagnostic.code() == code);
            let diagnostic =
                last.unwrap_or_else(|| Diagnostic::engine(code, code.default_description()));
            // A code is explained as documented, whatever this shell's policy
            // says about its own diagnostics.
            let rendered = sink.render(&diagnostic, &()).unwrap_or_default();
            emit(&tx, Val::String(rendered)).await;
            return Ok(());
        }
        if let Some(retired) = RetiredCode::find(target) {
            let rendered = sink.render_retired(retired).unwrap_or_default();
            emit(&tx, Val::String(rendered)).await;
            return Ok(());
        }
        return Err(Diagnostic::for_code(
            fshell_core::diagnostic::ErrorCode::InvalidArgument,
            format!("explain: unknown error code '{target}'"),
        )
        .with_help("Pass a code from `explain --list`; retired codes are listed there too.")
        .maybe_with_span(span));
    }

    let rendered = match env.get_last_error() {
        Some(last) => sink.render(&last, &env),
        None => Some("No error has occurred in this session.".to_string()),
    };
    emit(
        &tx,
        Val::String(rendered.unwrap_or_else(|| "No error has occurred in this session.".into())),
    )
    .await;
    Ok(())
}
