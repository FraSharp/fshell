// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The results an interactive session showed, kept so a later command can
//! reach them without running the earlier one again.
//!
//! `_` names the last result; the log keeps the ones before it. It lives in
//! memory and ends with the session: a result holds whatever its command
//! read, an environment listing or a decrypted value among them, and a log
//! that outlived the session would write that to disk.

use fshell_core::Val;
use std::collections::VecDeque;
use std::sync::Arc;

/// How many results the log keeps.
pub const KEPT_RESULTS: usize = 100;
/// The approximate memory the kept results may take together.
pub const KEPT_BYTES: usize = 64 * 1024 * 1024;

/// One kept result.
#[derive(Debug, Clone)]
pub struct StoredResult {
    /// Its place in the session, counting from 1.
    pub number: u64,
    /// The ledger row of the command that produced it, when one was recorded.
    pub history_id: Option<i64>,
    pub command: String,
    pub value: Val,
    /// Approximately how much memory the value takes.
    pub size: usize,
}

impl StoredResult {
    /// How many items the value holds: the records of a list, otherwise one.
    pub fn items(&self) -> usize {
        match &self.value {
            Val::List(items) => items.len(),
            _ => 1,
        }
    }
}

/// The session's results, newest last.
#[derive(Debug, Default)]
pub struct ResultLog {
    results: VecDeque<Arc<StoredResult>>,
    bytes: usize,
    next: u64,
}

impl ResultLog {
    /// Keep `value` as the result of `command`, dropping the oldest results
    /// once the log is over its bounds. A value larger than the whole budget
    /// is not kept. Returns its number when it is kept.
    pub fn record(&mut self, command: &str, history_id: Option<i64>, value: Val) -> Option<u64> {
        let size = approximate_size(&value);
        if size > KEPT_BYTES {
            return None;
        }
        self.next += 1;
        let number = self.next;
        self.results.push_back(Arc::new(StoredResult {
            number,
            history_id,
            command: command.to_string(),
            value,
            size,
        }));
        self.bytes += size;
        while self.results.len() > KEPT_RESULTS || self.bytes > KEPT_BYTES {
            match self.results.pop_front() {
                Some(dropped) => self.bytes -= dropped.size,
                None => break,
            }
        }
        Some(number)
    }

    /// The result `back` places from the newest: 1 is the last one.
    pub fn back(&self, back: usize) -> Option<Arc<StoredResult>> {
        if back == 0 {
            return None;
        }
        let index = self.results.len().checked_sub(back)?;
        self.results.get(index).cloned()
    }

    /// The result of the ledger row `id`.
    pub fn for_history_id(&self, id: i64) -> Option<Arc<StoredResult>> {
        self.results
            .iter()
            .rev()
            .find(|result| result.history_id == Some(id))
            .cloned()
    }

    /// Every kept result, newest first.
    pub fn newest_first(&self) -> Vec<Arc<StoredResult>> {
        self.results.iter().rev().cloned().collect()
    }
}

/// Roughly how many bytes `value` holds in memory.
pub fn approximate_size(value: &Val) -> usize {
    let own = std::mem::size_of::<Val>();
    own + match value {
        Val::String(text) => text.len(),
        Val::Blob(bytes) => bytes.len(),
        Val::List(items) => items.iter().map(approximate_size).sum(),
        Val::Map(map) => map
            .iter()
            .map(|(key, value)| key.len() + approximate_size(value))
            .sum(),
        Val::Null
        | Val::Bool(_)
        | Val::Int(_)
        | Val::Float(_)
        | Val::DateTime(_)
        | Val::ObjectGraph { .. }
        | Val::Capability(_)
        | Val::ReactiveStream(_) => 0,
    }
}
