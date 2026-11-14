// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `history`: query the command ledger.
//!
//! The ledger is written by every entry point, including `-c` and scripts, so
//! the query side lives in the builtins rather than the interactive shell. The
//! interactive handler in `fshell-repl` keeps the full-screen explorer and
//! delegates the rest here.

use fshell_core::{FxIndexMap, ShellError, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature, Value,
    ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_history as history;
use miette::SourceSpan;
use std::sync::Arc;
use ustr::ustr;

pub static HISTORY: CommandSpec = CommandSpec {
    name: "history",
    aliases: &[],
    summary: "Query the command ledger",
    description: "The ledger records every command the shell ran, from the prompt, \
        `-c`, scripts and POSIX programs, with its directory, duration, exit status \
        and origin. `history` emits one record per entry, newest first; QUERY keeps \
        the commands containing it. Run alone at an interactive terminal it opens a \
        full-screen explorer instead.",
    signature: Signature {
        flags: &[
            Flag::switch(
                "interactive",
                Some('i'),
                Some("interactive"),
                "Open the full-screen explorer",
            ),
            Flag::switch(
                "stats",
                None,
                Some("stats"),
                "One record of totals, success rate and the most used commands",
            ),
            Flag::switch(
                "cwd",
                None,
                Some("cwd"),
                "Only commands run in this directory",
            ),
            Flag::switch(
                "session",
                None,
                Some("session"),
                "Only commands of this shell session",
            ),
            Flag::switch(
                "global",
                None,
                Some("global"),
                "Every directory and session, overriding --cwd and --session",
            ),
            Flag::switch(
                "host",
                None,
                Some("host"),
                "Only commands run on this machine",
            ),
            Flag {
                id: "exit",
                short: None,
                long: Some("exit"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "STATUS",
                    kind: ValueKind::Int,
                }),
                description: "Only commands that exited with STATUS",
            },
            Flag {
                id: "limit",
                short: None,
                long: Some("limit"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "N",
                    kind: ValueKind::Count,
                }),
                description: "At most N entries",
            },
        ],
        positionals: &[Positional {
            name: "QUERY",
            kind: ValueKind::Text,
            description: "Only commands containing this text",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "history --exit 1 --limit 10",
            explanation: "The last ten failures.",
        },
        Example {
            input: "history --global | filter invocation == \"command\" | sort duration_ms desc | limit 5",
            explanation: "The five slowest `-c` invocations.",
        },
    ],
    related: &[],
    contract: Contract {
        query: true,
        ..Contract::NONE
    },
};

#[derive(Default, Debug)]
pub struct HistoryOptions {
    pub interactive: bool,
    pub stats: bool,
    pub filter_exit: Option<i64>,
    pub filter_cwd: Option<String>,
    pub filter_session: Option<String>,
    pub filter_host: Option<String>,
    pub limit: Option<usize>,
    pub search_query: Option<String>,
}

impl HistoryOptions {
    pub fn from_arguments(args: &Arguments, env: &Env) -> Self {
        let global = args.flag("global");
        let session = || match env.vars.read().get("FSH_SESSION_ID") {
            Some(Val::String(session)) => Some(session.clone()),
            _ => None,
        };
        HistoryOptions {
            interactive: args.flag("interactive"),
            stats: args.flag("stats"),
            filter_exit: args.int("exit"),
            filter_cwd: (args.flag("cwd") && !global)
                .then(|| env.cwd().to_string_lossy().into_owned()),
            filter_session: (args.flag("session") && !global).then(session).flatten(),
            filter_host: args.flag("host").then(history::hostname),
            limit: args.int("limit").and_then(|n| usize::try_from(n).ok()),
            search_query: args.operand("QUERY").map(Val::to_text),
        }
    }
}

pub fn stats_value(stats: history::HistoryStats) -> Val {
    let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
    map.insert(ustr("total_commands"), Val::Int(stats.total_commands));
    map.insert(ustr("unique_commands"), Val::Int(stats.unique_commands));
    map.insert(ustr("success_rate_percent"), Val::Float(stats.success_rate));
    let top_commands = stats
        .top_commands
        .into_iter()
        .map(|(command, count)| {
            let mut entry = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            entry.insert(ustr("command"), Val::String(command));
            entry.insert(ustr("count"), Val::Int(count));
            Val::Map(entry)
        })
        .collect();
    map.insert(ustr("top_commands"), Val::List(top_commands));
    Val::Map(map)
}

/// The ledger query the parsed options select.
pub fn history_query(options: &HistoryOptions) -> history::HistoryQuery {
    history::HistoryQuery {
        limit: options.limit,
        command: options.search_query.clone(),
        cwd: options.filter_cwd.clone(),
        session: options.filter_session.clone(),
        host: options.filter_host.clone(),
        exit_code: options.filter_exit,
        invocation: None,
    }
}

fn history_ledger() -> Result<Arc<history::HistoryStore>, ShellError> {
    // A one-shot process records its own invocation on a worker thread and
    // never installs the shared handle, so the query opens the ledger itself.
    history::init().map_err(|error| error.to_string().into())
}

pub fn history_entries(options: &HistoryOptions) -> Result<Vec<history::HistoryEntry>, String> {
    history_ledger()
        .map_err(|error| error.to_string())?
        .query(&history_query(options))
        .map_err(|error| error.to_string())
}

pub fn history_stats() -> Result<history::HistoryStats, String> {
    history_ledger()
        .map_err(|error| error.to_string())?
        .stats()
        .map_err(|error| error.to_string())
}

pub fn history_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let options = HistoryOptions::from_arguments(&args, env);

    if options.stats {
        let stats = history_stats()?;
        tx.blocking_send(PipelinePayload::Data(Arc::new(stats_value(stats))))
            .map_err(|_| "history: output channel closed".to_string())?;
        return Ok(());
    }

    let go_interactive = options.interactive
        || (args.is_empty() && fshell_engine::is_stdout_a_tty() && in_rx.is_none());
    if go_interactive {
        return Err("history: interactive mode requires the interactive shell".into());
    }

    for entry in history_entries(&options)? {
        if tx
            .blocking_send(PipelinePayload::Data(Arc::new(entry.to_val())))
            .is_err()
        {
            break;
        }
    }

    Ok(())
}
