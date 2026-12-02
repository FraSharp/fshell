// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `out`: reach a result the interactive session showed earlier.

use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, FxIndexMap, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature, Value,
    ValueKind,
};
use fshell_engine::results::StoredResult;
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;
use ustr::ustr;

const CMD: &str = "out";

pub static OUT: CommandSpec = CommandSpec {
    name: CMD,
    aliases: &[],
    summary: "Emit a result the session showed earlier",
    description: "The interactive shell keeps the results it shows, a pipeline's records or \
        an expression's value, numbered from 1 for the session, so a later command can use \
        one without running its command again. `out` alone emits the last; NUMBER, `--back` \
        and `--id` pick another. `out --list` lists what is kept. The results stay in memory \
        and end with the session: the last 100, up to 64 MiB together.",
    notes: include_str!("../notes/out.md"),
    signature: Signature {
        flags: &[
            Flag {
                id: "back",
                short: Some('b'),
                long: Some("back"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "N",
                    kind: ValueKind::Count,
                }),
                description: "The result N places from the newest: 1 is the last",
            },
            Flag {
                id: "id",
                short: None,
                long: Some("id"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "ID",
                    kind: ValueKind::Int,
                }),
                description: "The result of the command `history` lists with this id",
            },
            Flag::switch(
                "list",
                Some('l'),
                Some("list"),
                "One record per kept result, newest first",
            ),
        ],
        positionals: &[Positional {
            name: "NUMBER",
            kind: ValueKind::Count,
            description: "The result with this number, as `out --list` shows it",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "out --back 2 | map name",
            explanation: "The names from the result before the last one.",
        },
        Example {
            input: "out --list",
            explanation: "What the session has kept.",
        },
    ],
    related: &["history"],
    contract: Contract {
        query: true,
        schema: Some(crate::schema::out_schema),
        ..Contract::NONE
    },
};

pub fn out_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let number = match args.operand("NUMBER") {
        Some(Val::Int(number)) => Some(*number),
        _ => None,
    };
    let back = args.int("back");
    let id = args.int("id");
    let chosen = [
        number.is_some(),
        back.is_some(),
        id.is_some(),
        args.flag("list"),
    ]
    .into_iter()
    .filter(|chosen| *chosen)
    .count();
    if chosen > 1 {
        return Err(Diagnostic::for_code(
            ErrorCode::InvalidArgument,
            format!(
                "{CMD}: NUMBER, `--back`, `--id` and `--list` each choose what to emit; give one"
            ),
        ));
    }
    if args.flag("list") {
        let listed: Vec<Arc<StoredResult>> = env.results.lock().newest_first();
        for result in listed {
            if tx
                .blocking_send(PipelinePayload::Data(Arc::new(listing(&result))))
                .is_err()
            {
                break;
            }
        }
        return Ok(());
    }
    let found = {
        let log = env.results.lock();
        match (number, back, id) {
            (Some(number), _, _) => log
                .newest_first()
                .into_iter()
                .find(|result| i64::try_from(result.number).is_ok_and(|n| n == number)),
            (_, Some(back), _) => usize::try_from(back).ok().and_then(|back| log.back(back)),
            (_, _, Some(id)) => log.for_history_id(id),
            _ => log.back(1),
        }
    };
    let Some(result) = found else {
        let which = match (number, back, id) {
            (Some(number), _, _) => format!("result {number}"),
            (_, Some(back), _) => format!("a result {back} back"),
            (_, _, Some(id)) => format!("a result of history entry {id}"),
            _ => "a result".to_string(),
        };
        return Err(Diagnostic::for_code(
            ErrorCode::NotFound,
            format!("{CMD}: this session has not kept {which}"),
        )
        .with_help("the interactive shell keeps the results it shows; `out --list` lists them"));
    };
    let items: Vec<Val> = match &result.value {
        Val::List(items) => items.clone(),
        value => vec![value.clone()],
    };
    for item in items {
        if tx
            .blocking_send(PipelinePayload::Data(Arc::new(item)))
            .is_err()
        {
            break;
        }
    }
    Ok(())
}

fn listing(result: &StoredResult) -> Val {
    let mut record = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
    record.insert(
        ustr("number"),
        Val::Int(i64::try_from(result.number).unwrap_or(i64::MAX)),
    );
    record.insert(ustr("id"), result.history_id.map_or(Val::Null, Val::Int));
    record.insert(ustr("command"), Val::String(result.command.clone()));
    record.insert(
        ustr("items"),
        Val::Int(i64::try_from(result.items()).unwrap_or(i64::MAX)),
    );
    record.insert(
        ustr("size"),
        Val::Int(i64::try_from(result.size).unwrap_or(i64::MAX)),
    );
    Val::Map(record)
}
