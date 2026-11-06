// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `history`: query the command ledger.
//!
//! The ledger is written by every entry point, including `-c` and scripts, so
//! the query side lives in the builtins rather than the interactive shell. The
//! interactive handler in `fshell-repl` keeps the full-screen explorer and
//! delegates the rest here.

use fshell_core::{FxIndexMap, ShellError, Val};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_history as history;
use miette::SourceSpan;
use std::sync::Arc;
use ustr::ustr;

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

pub fn parse_history_options(
    args: &[Val],
    env: &Env,
) -> Result<HistoryOptions, fshell_core::ShellError> {
    let mut options = HistoryOptions::default();
    let mut i = 0;
    while i < args.len() {
        if let Val::String(s) = &args[i] {
            if s == "-i" || s == "--interactive" {
                options.interactive = true;
            } else if s == "--stats" {
                options.stats = true;
            } else if s == "--cwd" {
                options.filter_cwd = Some(env.cwd().to_string_lossy().into_owned());
            } else if s == "--session" {
                let vars = env.vars.read();
                if let Some(Val::String(sess)) = vars.get("FSH_SESSION_ID") {
                    options.filter_session = Some(sess.clone());
                }
            } else if s == "--global" {
                options.filter_cwd = None;
                options.filter_session = None;
            } else if s == "--host" {
                options.filter_host = Some(history::hostname());
            } else if s == "--exit" && i + 1 < args.len() {
                i += 1;
                if let Val::Int(code) = args[i] {
                    options.filter_exit = Some(code);
                } else if let Val::String(code_str) = &args[i]
                    && let Ok(code) = code_str.parse::<i64>()
                {
                    options.filter_exit = Some(code);
                }
            } else if s == "--limit" && i + 1 < args.len() {
                i += 1;
                if let Val::Int(limit) = args[i] {
                    if limit < 0 {
                        return Err(format!(
                            "--limit requires a non-negative integer, got {}",
                            limit
                        )
                        .into());
                    }
                    options.limit = Some(limit as usize);
                } else if let Val::String(limit) = &args[i]
                    && let Ok(limit) = limit.parse::<usize>()
                {
                    options.limit = Some(limit);
                }
            } else if s.starts_with('-') {
                return Err(format!("Unknown option: {}", s).into());
            } else {
                options.search_query = Some(s.clone());
            }
        }
        i += 1;
    }
    Ok(options)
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
    args: Vec<Val>,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let options = parse_history_options(&args, env)?;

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
