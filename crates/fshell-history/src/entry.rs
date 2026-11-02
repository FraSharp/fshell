// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use chrono::{TimeZone, Utc};
use fshell_core::{FxIndexMap, Val};
use ustr::ustr;

/// One recorded command.
#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub id: i64,
    pub command: String,
    pub cwd: String,
    pub timestamp_ms: i64,
    pub duration_ms: i64,
    pub exit_code: Option<i64>,
    pub hostname: String,
    pub username: String,
    pub session_id: String,
}

impl HistoryEntry {
    /// The entry as a pipeline record, so `history | filter …` works on
    /// named fields instead of columns of text.
    pub fn to_val(&self) -> Val {
        let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        map.insert(ustr("id"), Val::Int(self.id));
        map.insert(ustr("command"), Val::String(self.command.clone()));
        map.insert(ustr("cwd"), Val::String(self.cwd.clone()));
        // A timestamp SQLite accepted but no calendar can represent is
        // reported as unknown rather than as the time of the query.
        map.insert(
            ustr("timestamp"),
            match Utc.timestamp_millis_opt(self.timestamp_ms).single() {
                Some(datetime) => Val::DateTime(datetime),
                None => Val::Null,
            },
        );
        map.insert(ustr("duration_ms"), Val::Int(self.duration_ms));
        map.insert(
            ustr("exit_code"),
            match self.exit_code {
                Some(code) => Val::Int(code),
                None => Val::Null,
            },
        );
        map.insert(ustr("hostname"), Val::String(self.hostname.clone()));
        map.insert(ustr("username"), Val::String(self.username.clone()));
        map.insert(ustr("session_id"), Val::String(self.session_id.clone()));
        Val::Map(map)
    }
}
