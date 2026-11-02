// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use chrono::{TimeZone, Utc};
use fshell_core::{FxIndexMap, Val};
use std::fmt;
use ustr::ustr;

/// What started a command.
///
/// The shell runs commands from a prompt, from `-c`, from a script, and
/// through the POSIX frontend; a ledger that cannot tell them apart answers
/// "what did this machine run" but not "what did the agent run".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invocation {
    /// A line typed at the prompt.
    Interactive,
    /// `fsh -c '…'`.
    Command,
    /// A script file passed to `fsh`.
    Script,
    /// A program evaluated by the POSIX frontend (`--posix` or a shebang).
    Posix,
}

impl Invocation {
    /// Every kind, for validation and reporting.
    pub const ALL: [Self; 4] = [Self::Interactive, Self::Command, Self::Script, Self::Posix];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Command => "command",
            Self::Script => "script",
            Self::Posix => "posix",
        }
    }

    /// The kind a stored ledger row names, if it names one this build knows.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|invocation| invocation.as_str() == value)
    }
}

impl fmt::Display for Invocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One recorded command.
#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub id: i64,
    pub command: String,
    pub cwd: String,
    pub timestamp_ms: i64,
    /// `None` while the command runs, and for one that never reported back —
    /// a process replaced by `exec`, or killed.
    pub duration_ms: Option<i64>,
    pub exit_code: Option<i64>,
    pub hostname: String,
    pub username: String,
    pub session_id: String,
    pub invocation: Invocation,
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
        map.insert(
            ustr("duration_ms"),
            match self.duration_ms {
                Some(duration) => Val::Int(duration),
                None => Val::Null,
            },
        );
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
        map.insert(
            ustr("invocation"),
            Val::String(self.invocation.as_str().to_string()),
        );
        Val::Map(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invocation_kinds_round_trip_through_their_names() {
        for invocation in Invocation::ALL {
            assert_eq!(
                Invocation::parse(invocation.as_str()),
                Some(invocation),
                "{invocation} must parse back to itself"
            );
        }
        assert_eq!(Invocation::parse("prompt"), None);
        assert_eq!(Invocation::parse("Interactive"), None);
    }

    #[test]
    fn an_unfinished_command_reports_unknown_duration_and_status() {
        let entry = HistoryEntry {
            id: 1,
            command: "sleep 100".into(),
            cwd: "/w".into(),
            timestamp_ms: 1_700_000_000_000,
            duration_ms: None,
            exit_code: None,
            hostname: "h".into(),
            username: "u".into(),
            session_id: "s".into(),
            invocation: Invocation::Command,
        };
        let Val::Map(fields) = entry.to_val() else {
            unreachable!("a history entry is a map");
        };
        assert_eq!(fields.get(&ustr("duration_ms")), Some(&Val::Null));
        assert_eq!(fields.get(&ustr("exit_code")), Some(&Val::Null));
        assert_eq!(
            fields.get(&ustr("invocation")),
            Some(&Val::String("command".into()))
        );
    }
}
