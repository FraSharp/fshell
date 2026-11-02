// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! History as the line editor uses it.
//!
//! The ledger itself — schema, queries, recording — lives in `fshell-history`.
//! What stays here answers keystrokes: up-arrow recall, autosuggest hints and
//! completion need distinct commands in memory, and a hint on every character
//! typed must not touch the disk.

use fshell_core::lock::{Mutex, RwLock};
use std::collections::HashSet;

pub use fshell_history::{
    HistoryCursor, HistoryEntry, HistoryError, HistoryPage, HistoryQuery, HistoryStats,
    HistoryStore, Invocation, NewEntry, Origin, Run, hostname, now_ms, shared as shared_store,
    username,
};

/// Serializes tests that install the process-wide ledger handle.
#[cfg(test)]
pub static TEST_DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// How many distinct commands back up-arrow recall keeps in memory.
const HISTORY_MEM_CACHE_CAPACITY: usize = 5000;

static HISTORY_MEM_CACHE: RwLock<Option<Vec<String>>> = RwLock::new(None);
static RECENT_COMMANDS_CACHE: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// The ledger this process records into.
pub fn ledger() -> Result<std::sync::Arc<HistoryStore>, HistoryError> {
    shared_store().ok_or(HistoryError::Unavailable)
}

/// Commands starting with `prefix` that are worth completing, most frequent
/// first.
pub fn query_frequent_by_prefix(
    prefix: &str,
    limit: usize,
) -> Result<Vec<(String, i64)>, HistoryError> {
    ledger()?.frequent_by_prefix(prefix, limit)
}

/// Fill the recall cache from the ledger, once per process.
pub fn ensure_history_mem_cache() {
    populate_history_mem_cache();
}

/// Fill the cache from the database without holding its lock across the query.
///
/// Loading takes the ledger's locks, and [`clear_caches`] takes those first and
/// this cache second. Holding this cache's write lock while loading would
/// invert the order and deadlock the two.
fn populate_history_mem_cache() {
    if HISTORY_MEM_CACHE.read().is_some() {
        return;
    }
    let commands = match shared_store() {
        Some(store) => store
            .recent_commands(HISTORY_MEM_CACHE_CAPACITY)
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let mut cache = HISTORY_MEM_CACHE.write();
    if cache.is_none() {
        *cache = Some(commands);
    }
}

pub fn clear_history_mem_cache() {
    *HISTORY_MEM_CACHE.write() = None;
}

/// Drop every cache, so the next read reflects the ledger on disk.
pub fn clear_caches() {
    clear_history_mem_cache();
    *RECENT_COMMANDS_CACHE.lock() = None;
}

/// Put a newly recorded command at the front of the recall cache.
pub fn record_command_in_memory(command: &str) {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return;
    }
    populate_history_mem_cache();
    let mut cache = HISTORY_MEM_CACHE.write();
    let Some(commands) = cache.as_mut() else {
        return;
    };
    if commands.first().map(String::as_str) == Some(trimmed) {
        return;
    }
    commands.retain(|cached| cached != trimmed);
    commands.insert(0, trimmed.to_string());
    commands.truncate(HISTORY_MEM_CACHE_CAPACITY);
}

/// The completion an inline autosuggest hint offers for `prefix`, i.e. the
/// rest of the most recently used command that starts with it.
///
/// Answered from memory: zero disk I/O on the keystroke hot path.
pub fn query_history_hint(prefix: &str) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }
    ensure_history_mem_cache();
    let cache = HISTORY_MEM_CACHE.read();
    cache.as_ref()?.iter().find_map(|command| {
        command
            .starts_with(prefix)
            .then(|| command[prefix.len()..].to_string())
            .filter(|suffix| !suffix.is_empty())
    })
}

/// Distinct commands starting with `prefix`, most recent first, for arrow-key
/// navigation. A `limit` of 0 returns every match.
pub fn query_history_prefix(prefix: &str, limit: usize) -> Vec<String> {
    ensure_history_mem_cache();
    let cache = HISTORY_MEM_CACHE.read();
    let matching = cache
        .iter()
        .flatten()
        .filter(|command| command.starts_with(prefix));
    if limit > 0 {
        matching.take(limit).cloned().collect()
    } else {
        matching.cloned().collect()
    }
}

/// The commands run most recently, for "did you mean" and recent-command
/// surfaces.
pub fn get_recent_commands_cached() -> HashSet<String> {
    if let Some(cached) = RECENT_COMMANDS_CACHE.lock().as_ref() {
        return cached.clone();
    }
    let recent: HashSet<String> = shared_store()
        .and_then(|store| store.query(&HistoryQuery::latest(50)).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|entry| entry.command)
        .collect();
    *RECENT_COMMANDS_CACHE.lock() = Some(recent.clone());
    recent
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated_store(name: &str) -> (tempfile::TempDir, std::sync::Arc<HistoryStore>) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let store = fshell_history::init_at(directory.path().join(name)).expect("ledger");
        clear_caches();
        (directory, store)
    }

    #[test]
    fn recall_lists_each_command_once_and_most_recent_first() {
        let _guard = TEST_DB_LOCK.blocking_lock();
        let (_directory, store) = isolated_store("recall.db");
        for (index, command) in ["ls", "cd x", "ls", "echo 100%", "echo 1000"]
            .into_iter()
            .enumerate()
        {
            store
                .record(&NewEntry {
                    command,
                    timestamp_ms: index as i64,
                    invocation: Invocation::Interactive,
                    origin: &Origin {
                        cwd: "/w".to_string(),
                        session_id: "s".to_string(),
                        hostname: "h".to_string(),
                        username: "u".to_string(),
                    },
                })
                .expect("recorded")
                .finish(0);
        }
        clear_history_mem_cache();

        assert_eq!(
            query_history_prefix("", 0),
            ["echo 1000", "echo 100%", "ls", "cd x"],
            "repeats collapse to their latest use"
        );
        assert_eq!(query_history_hint("echo 1"), Some("000".to_string()));
        assert_eq!(query_history_hint("nope"), None);
        fshell_history::reset_shared();
    }

    #[test]
    fn recording_in_memory_moves_a_repeat_to_the_front() {
        let _guard = TEST_DB_LOCK.blocking_lock();
        let (_directory, _store) = isolated_store("memory.db");
        record_command_in_memory("cargo build");
        record_command_in_memory("cargo test");
        record_command_in_memory("cargo build");
        assert_eq!(
            query_history_prefix("cargo", 0),
            ["cargo build", "cargo test"]
        );
        fshell_history::reset_shared();
    }
}
