// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::entry::{HistoryEntry, Invocation};
use crate::error::HistoryError;
use crate::origin::Origin;
use r2d2::{ManageConnection, Pool, PooledConnection};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A command about to be recorded.
///
/// Recording is split in two steps — [`HistoryStore::record`] before the
/// command runs, [`Run::finish`] with its exit status after — so a command
/// that replaces the process (`exec`, `reload`) is in the ledger without
/// pretending to have finished.
pub struct NewEntry<'a> {
    pub command: &'a str,
    pub timestamp_ms: i64,
    pub invocation: Invocation,
    pub origin: &'a Origin,
}

/// A recorded command that has not reported its end yet.
///
/// Dropping it without [`finish`](Self::finish) leaves the row open, which is
/// what a command killed mid-run looked like. Recording is best-effort: a
/// ledger that cannot be written must never fail the command it describes.
pub struct Run<'a> {
    store: &'a HistoryStore,
    id: i64,
    started: Instant,
}

impl Run<'_> {
    /// The row this run occupies.
    pub fn id(&self) -> i64 {
        self.id
    }

    /// Complete the row with how the command ended.
    pub fn finish(self, exit_code: i64) {
        let duration_ms = i64::try_from(self.started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let _ = self.store.finish(self.id, duration_ms, exit_code);
    }
}

/// Which entries a query returns. Every `Some` field narrows the result.
#[derive(Debug, Clone, Default)]
pub struct HistoryQuery {
    pub limit: Option<usize>,
    /// Substring of the command; `%`, `_` and `\` match themselves.
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub session: Option<String>,
    pub host: Option<String>,
    pub exit_code: Option<i64>,
    pub invocation: Option<Invocation>,
}

impl HistoryQuery {
    /// The `limit` most recent entries.
    pub fn latest(limit: usize) -> Self {
        Self {
            limit: Some(limit),
            ..Self::default()
        }
    }
}

/// Totals over the whole ledger.
#[derive(Debug, Clone)]
pub struct HistoryStats {
    pub total_commands: i64,
    pub unique_commands: i64,
    pub success_rate: f64,
    pub top_commands: Vec<(String, i64)>,
}

/// A position in the ledger: the `(timestamp, id)` of an entry already read.
///
/// Timestamps repeat — a loop runs the same command many times in a
/// millisecond, and two shells share one — so paging needs the id to keep its
/// place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryCursor {
    pub timestamp_ms: i64,
    pub id: i64,
}

/// One page of entries, and whether the ledger holds more after it.
#[derive(Debug, Clone)]
pub struct HistoryPage {
    pub entries: Vec<HistoryEntry>,
    pub has_more: bool,
}

const ENTRY_COLUMNS: &str = "id, command, cwd, timestamp, duration_ms, exit_code, \
     hostname, username, session_id, invocation";

/// How long a caller waits for a free pooled connection.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
/// How long SQLite waits for another process holding the write lock. Several
/// shells — including agents running `fsh -c` — write this file at once.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The schema this build reads and writes. Migrations go through
/// [`HistoryStore::migrate`].
const SCHEMA_VERSION: i64 = 2;

/// A handle to the history database.
pub struct HistoryStore {
    path: PathBuf,
    pool: Pool<HistoryConnectionManager>,
}

impl HistoryStore {
    /// Open (creating if needed) the ledger at `path` and bring its schema up
    /// to date.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, HistoryError> {
        let path = path.into();
        let manager = HistoryConnectionManager { path: path.clone() };
        // Building eagerly connects, so an unwritable location fails here
        // rather than on the first command the user runs.
        let pool = Pool::builder()
            .max_size(4)
            .min_idle(Some(1))
            .connection_timeout(CONNECTION_TIMEOUT)
            .build(manager)?;
        let store = Self { path, pool };
        store.create_schema()?;
        Ok(store)
    }

    /// The file this handle reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn connection(&self) -> Result<PooledConnection<HistoryConnectionManager>, HistoryError> {
        self.pool.get().map_err(HistoryError::from)
    }

    fn with_connection<T>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, HistoryError> {
        let conn = self.connection()?;
        f(&conn).map_err(HistoryError::from)
    }

    fn create_schema(&self) -> Result<(), HistoryError> {
        let mut conn = self.connection()?;
        // Write-ahead logging is a property of the file, not the connection:
        // readers in another process keep working while this one writes.
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if table_exists(&conn, "history")? && version >= SCHEMA_VERSION {
            return Ok(());
        }
        // Work is needed. Take the write lock before deciding what: two
        // processes can open the same fresh ledger at the same time — the
        // interactive shell and the worker recording its invocation, or a
        // `history` query beside both — and only one may create the table.
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        let transaction = conn.unchecked_transaction()?;
        let version: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if !table_exists(&transaction, "history")? {
            transaction.execute_batch(CREATE_SCHEMA)?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        } else if version < SCHEMA_VERSION {
            migrate(&transaction, version)?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Record a command that is about to run.
    pub fn record(&self, entry: &NewEntry<'_>) -> Result<Run<'_>, HistoryError> {
        let id = self.with_connection(|conn| {
            conn.execute(
                "INSERT INTO history
                     (command, cwd, timestamp, duration_ms, exit_code,
                      hostname, username, session_id, invocation)
                 VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5, ?6, ?7)",
                params![
                    entry.command,
                    entry.origin.cwd,
                    entry.timestamp_ms,
                    entry.origin.hostname,
                    entry.origin.username,
                    entry.origin.session_id,
                    entry.invocation.as_str(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })?;
        Ok(Run {
            store: self,
            id,
            started: Instant::now(),
        })
    }

    /// Complete a row created by [`record`](Self::record).
    pub fn finish(&self, id: i64, duration_ms: i64, exit_code: i64) -> Result<(), HistoryError> {
        self.with_connection(|conn| {
            conn.execute(
                "UPDATE history SET duration_ms = ?1, exit_code = ?2 WHERE id = ?3",
                params![duration_ms, exit_code, id],
            )?;
            Ok(())
        })
    }

    /// Remove one entry. Returns whether it existed.
    pub fn delete(&self, id: i64) -> Result<bool, HistoryError> {
        self.with_connection(|conn| {
            let removed = conn.execute("DELETE FROM history WHERE id = ?1", params![id])?;
            Ok(removed > 0)
        })
    }

    /// Every matching entry, most recent first.
    pub fn query(&self, query: &HistoryQuery) -> Result<Vec<HistoryEntry>, HistoryError> {
        let (clause, params) = filter_clause(query);
        let mut sql = format!(
            "SELECT {ENTRY_COLUMNS} FROM history {clause} ORDER BY timestamp DESC, id DESC"
        );
        if let Some(limit) = query.limit {
            sql.push_str(&format!(" LIMIT {limit}"));
        }
        self.with_connection(|conn| select_entries(conn, &sql, &params))
    }

    /// One page of matching entries, starting after `after`.
    ///
    /// `limit` is the page size; `query.limit` is ignored in favour of it.
    /// Paging by cursor rather than by offset keeps the scan on the index and
    /// keeps rows from shifting when another shell records a command while
    /// the page is being read.
    pub fn page(
        &self,
        query: &HistoryQuery,
        after: Option<HistoryCursor>,
        limit: usize,
    ) -> Result<HistoryPage, HistoryError> {
        let limit = limit.max(1);
        let (mut clause, mut params) = filter_clause(query);
        if let Some(cursor) = after {
            clause.push_str(" AND (timestamp < ? OR (timestamp = ? AND id < ?))");
            params.push(Box::new(cursor.timestamp_ms));
            params.push(Box::new(cursor.timestamp_ms));
            params.push(Box::new(cursor.id));
        }
        // One row beyond the page tells the caller whether to ask again
        // without a second COUNT over the whole ledger.
        let sql = format!(
            "SELECT {ENTRY_COLUMNS} FROM history {clause} \
             ORDER BY timestamp DESC, id DESC LIMIT {}",
            limit.saturating_add(1)
        );
        let mut entries = self.with_connection(|conn| select_entries(conn, &sql, &params))?;
        let has_more = entries.len() > limit;
        entries.truncate(limit);
        Ok(HistoryPage { entries, has_more })
    }

    /// Each matching command once, as its most recent entry: what a search
    /// lists, where repeating a command must not repeat the row.
    pub fn search(&self, query: &HistoryQuery) -> Result<Vec<HistoryEntry>, HistoryError> {
        let (clause, params) = filter_clause(query);
        let mut sql = format!(
            "SELECT {ENTRY_COLUMNS} FROM history WHERE id IN \
             (SELECT MAX(id) FROM history {clause} GROUP BY command) \
             ORDER BY timestamp DESC, id DESC"
        );
        if let Some(limit) = query.limit {
            sql.push_str(&format!(" LIMIT {limit}"));
        }
        self.with_connection(|conn| select_entries(conn, &sql, &params))
    }

    /// Distinct commands, most recently used first, at most `limit` of them.
    ///
    /// This is what up-arrow recall and history search offer: repeating a
    /// command must not add a second copy of it.
    pub fn recent_commands(&self, limit: usize) -> Result<Vec<String>, HistoryError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT command FROM history
                 GROUP BY command
                 ORDER BY MAX(id) DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], |row| row.get::<_, String>(0))?;
            rows.collect()
        })
    }

    /// The most recent command starting with `prefix`, for inline hints.
    pub fn recent_by_prefix(&self, prefix: &str) -> Result<Option<(String, i64)>, HistoryError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT command, timestamp
                 FROM history
                 WHERE substr(command, 1, length(?1)) = ?1
                 ORDER BY timestamp DESC, id DESC
                 LIMIT 1",
            )?;
            let mut rows = stmt.query_map(params![prefix], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            match rows.next() {
                Some(row) => Ok(Some(row?)),
                None => Ok(None),
            }
        })
    }

    /// Commands starting with `prefix` and how often each ran, most frequent
    /// first. The prefix is literal: `_` and `%` are characters, not patterns.
    pub fn frequent_by_prefix(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<(String, i64)>, HistoryError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT command, COUNT(*) AS freq
                 FROM history
                 WHERE substr(command, 1, length(?1)) = ?1
                 GROUP BY command
                 ORDER BY freq DESC, MAX(timestamp) DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![prefix, limit as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            rows.collect()
        })
    }

    /// Totals over the whole ledger.
    pub fn stats(&self) -> Result<HistoryStats, HistoryError> {
        self.with_connection(|conn| {
            let total_commands: i64 =
                conn.query_row("SELECT COUNT(*) FROM history", [], |row| row.get(0))?;
            let unique_commands: i64 =
                conn.query_row("SELECT COUNT(DISTINCT command) FROM history", [], |row| {
                    row.get(0)
                })?;
            let successful: i64 = conn.query_row(
                "SELECT COUNT(*) FROM history WHERE exit_code = 0",
                [],
                |row| row.get(0),
            )?;
            let success_rate = if total_commands > 0 {
                (successful as f64 / total_commands as f64) * 100.0
            } else {
                0.0
            };
            let mut stmt = conn.prepare(
                "SELECT command, COUNT(*) AS count
                 FROM history GROUP BY command ORDER BY count DESC LIMIT 5",
            )?;
            let top_commands = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(HistoryStats {
                total_commands,
                unique_commands,
                success_rate,
                top_commands,
            })
        })
    }
}

impl HistoryEntry {
    /// Where to resume reading, with this entry as the last one shown.
    pub fn cursor(&self) -> HistoryCursor {
        HistoryCursor {
            timestamp_ms: self.timestamp_ms,
            id: self.id,
        }
    }
}

const CREATE_SCHEMA: &str = "
    CREATE TABLE history (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        command TEXT NOT NULL,
        cwd TEXT NOT NULL,
        timestamp INTEGER NOT NULL, -- milliseconds since epoch
        duration_ms INTEGER,        -- NULL while running, or if it never ended
        exit_code INTEGER,
        hostname TEXT NOT NULL,
        username TEXT NOT NULL,
        session_id TEXT NOT NULL,
        invocation TEXT NOT NULL
    );
    CREATE INDEX idx_history_command ON history(command);
    CREATE INDEX idx_history_exit_code_command ON history(exit_code, command);
    -- Paging reads by (timestamp, id): a plain timestamp index cannot order
    -- the rows that share a millisecond.
    CREATE INDEX idx_history_timestamp_id ON history(timestamp DESC, id DESC);
";

fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |_| Ok(()),
    )
    .optional()
    .map(|found| found.is_some())
}

/// Bring an existing ledger up to [`SCHEMA_VERSION`].
///
/// Version 1 (published up to 0.2.0) required `duration_ms` and knew nothing
/// about where a command came from; version 2 makes the duration nullable —
/// an unfinished or killed command has no duration — and records the
/// invocation. SQLite cannot drop a `NOT NULL` constraint in place, so the
/// table is rebuilt, which is the documented way to alter a table.
fn migrate(transaction: &Transaction<'_>, version: i64) -> Result<(), HistoryError> {
    if version < 2 {
        transaction.execute_batch(
            "CREATE TABLE history_v2 (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 command TEXT NOT NULL,
                 cwd TEXT NOT NULL,
                 timestamp INTEGER NOT NULL,
                 duration_ms INTEGER,
                 exit_code INTEGER,
                 hostname TEXT NOT NULL,
                 username TEXT NOT NULL,
                 session_id TEXT NOT NULL,
                 invocation TEXT NOT NULL
             );
             INSERT INTO history_v2
                 (id, command, cwd, timestamp, duration_ms, exit_code,
                  hostname, username, session_id, invocation)
                 SELECT id, command, cwd, timestamp, duration_ms, exit_code,
                        hostname, username, session_id, 'interactive'
                 FROM history;
             DROP TABLE history;
             ALTER TABLE history_v2 RENAME TO history;
             CREATE INDEX idx_history_command ON history(command);
             CREATE INDEX idx_history_exit_code_command ON history(exit_code, command);
             CREATE INDEX idx_history_timestamp_id
                 ON history(timestamp DESC, id DESC);",
        )?;
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    Ok(())
}

/// The `WHERE` clause and its parameters for a query.
fn filter_clause(query: &HistoryQuery) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
    let mut clause = "WHERE 1=1".to_string();
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(command) = &query.command {
        // A substring search: escape the LIKE metacharacters so a literal
        // `100%` stays a literal.
        let escaped = command
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        clause.push_str(" AND command LIKE ? ESCAPE '\\'");
        params.push(Box::new(format!("%{escaped}%")));
    }
    if let Some(cwd) = &query.cwd {
        clause.push_str(" AND cwd = ?");
        params.push(Box::new(cwd.clone()));
    }
    if let Some(session) = &query.session {
        clause.push_str(" AND session_id = ?");
        params.push(Box::new(session.clone()));
    }
    if let Some(host) = &query.host {
        clause.push_str(" AND hostname = ?");
        params.push(Box::new(host.clone()));
    }
    if let Some(exit_code) = query.exit_code {
        clause.push_str(" AND exit_code = ?");
        params.push(Box::new(exit_code));
    }
    if let Some(invocation) = query.invocation {
        clause.push_str(" AND invocation = ?");
        params.push(Box::new(invocation.as_str().to_string()));
    }
    (clause, params)
}

fn select_entries(
    conn: &Connection,
    sql: &str,
    params: &[Box<dyn rusqlite::ToSql>],
) -> rusqlite::Result<Vec<HistoryEntry>> {
    let mut stmt = conn.prepare(sql)?;
    let params: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = stmt.query_map(&params[..], |row| {
        Ok(HistoryEntry {
            id: row.get(0)?,
            command: row.get(1)?,
            cwd: row.get(2)?,
            timestamp_ms: row.get(3)?,
            duration_ms: row.get(4)?,
            exit_code: row.get(5)?,
            hostname: row.get(6)?,
            username: row.get(7)?,
            session_id: row.get(8)?,
            // A kind written by a newer shell reads as prompt history rather
            // than failing the whole query.
            invocation: Invocation::parse(&row.get::<_, String>(9)?)
                .unwrap_or(Invocation::Interactive),
        })
    })?;
    rows.collect()
}

#[derive(Clone)]
struct HistoryConnectionManager {
    path: PathBuf,
}

impl ManageConnection for HistoryConnectionManager {
    type Connection = Connection;
    type Error = rusqlite::Error;

    fn connect(&self) -> Result<Self::Connection, Self::Error> {
        let conn = Connection::open(&self.path)?;
        // Both pragmas are connection-local, so every pooled connection needs
        // them; `journal_mode` is persistent and set once in `create_schema`.
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // Never fsync on each insert: the ledger is not worth a stall on the
        // prompt's hot path, and WAL keeps it consistent without FULL.
        conn.execute_batch("PRAGMA synchronous=NORMAL")?;
        Ok(conn)
    }

    fn is_valid(&self, conn: &mut Self::Connection) -> Result<(), Self::Error> {
        conn.execute_batch("SELECT 1")
    }

    fn has_broken(&self, _conn: &mut Self::Connection) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store() -> (tempfile::TempDir, HistoryStore) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let store = HistoryStore::open(directory.path().join("history.db")).expect("open ledger");
        (directory, store)
    }

    fn origin() -> Origin {
        Origin {
            cwd: "/w".to_string(),
            session_id: "session".to_string(),
            hostname: "host".to_string(),
            username: "user".to_string(),
        }
    }

    fn log(store: &HistoryStore, command: &str, timestamp_ms: i64, exit_code: i64) {
        store
            .record(&NewEntry {
                command,
                timestamp_ms,
                invocation: Invocation::Interactive,
                origin: &origin(),
            })
            .expect("recorded")
            .finish(exit_code);
    }

    #[test]
    fn concurrent_opens_of_a_fresh_ledger_all_succeed() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("history.db");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let path = path.clone();
                scope.spawn(move || HistoryStore::open(path).expect("concurrent open"));
            }
        });
    }

    #[test]
    fn every_pooled_connection_shares_the_write_pragmas() {
        let (_directory, store) = test_store();
        let connections: Vec<_> = (0..4)
            .map(|_| store.connection().expect("connection"))
            .collect();
        for conn in connections {
            let synchronous: i64 = conn
                .query_row("PRAGMA synchronous", [], |row| row.get(0))
                .expect("synchronous");
            assert_eq!(synchronous, 1, "connections must use NORMAL, not FULL");
            let busy_timeout: i64 = conn
                .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
                .expect("busy timeout");
            assert_eq!(
                busy_timeout,
                BUSY_TIMEOUT.as_millis() as i64,
                "a concurrent writer must wait, not fail"
            );
        }
    }

    #[test]
    fn a_recorded_command_is_open_until_it_finishes() {
        let (_directory, store) = test_store();
        let run = store
            .record(&NewEntry {
                command: "sleep 100",
                timestamp_ms: 1000,
                invocation: Invocation::Command,
                origin: &origin(),
            })
            .expect("recorded");
        assert!(run.id() > 0);

        let running = store.query(&HistoryQuery::default()).expect("entries");
        assert_eq!(running[0].duration_ms, None, "still running");
        assert_eq!(running[0].exit_code, None, "still running");
        assert_eq!(running[0].invocation, Invocation::Command);

        run.finish(7);
        let finished = store.query(&HistoryQuery::default()).expect("entries");
        assert_eq!(finished[0].exit_code, Some(7));
        assert!(
            finished[0].duration_ms.is_some(),
            "finishing records how long it took"
        );
    }

    #[test]
    fn inserts_updates_and_queries_round_trip() {
        let (_directory, store) = test_store();
        log(&store, "cargo build", 1000, 0);
        log(&store, "cargo test", 2000, 0);
        log(&store, "invalid_cmd", 3000, 1);
        log(&store, "cd ..", 4000, 0);

        let all = store.query(&HistoryQuery::default()).expect("all entries");
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].command, "cd ..", "most recent first");
        assert_eq!(all[3].command, "cargo build");

        let cargo = store
            .query(&HistoryQuery {
                command: Some("cargo".into()),
                ..HistoryQuery::default()
            })
            .expect("cargo commands");
        assert_eq!(cargo.len(), 2);

        let successful = store
            .query(&HistoryQuery {
                exit_code: Some(0),
                ..HistoryQuery::default()
            })
            .expect("successful commands");
        assert_eq!(successful.len(), 3);

        let other_session = store
            .query(&HistoryQuery {
                session: Some("session".into()),
                ..HistoryQuery::default()
            })
            .expect("session commands");
        assert_eq!(other_session.len(), 4);

        assert!(store.delete(all[1].id).expect("deleted"));
        assert!(!store.delete(all[1].id).expect("deleted twice"));
        assert_eq!(
            store
                .query(&HistoryQuery::default())
                .expect("entries")
                .len(),
            3
        );
    }

    #[test]
    fn invocations_are_recorded_and_filterable() {
        let (_directory, store) = test_store();
        for invocation in Invocation::ALL {
            store
                .record(&NewEntry {
                    command: invocation.as_str(),
                    timestamp_ms: 1000,
                    invocation,
                    origin: &origin(),
                })
                .expect("recorded")
                .finish(0);
        }

        let one_shot = store
            .query(&HistoryQuery {
                invocation: Some(Invocation::Command),
                ..HistoryQuery::default()
            })
            .expect("entries");
        assert_eq!(one_shot.len(), 1);
        assert_eq!(one_shot[0].command, "command");
    }

    #[test]
    fn pages_walk_the_whole_matching_set_once() {
        let (_directory, store) = test_store();
        // Two commands share a timestamp: the id is what keeps the page from
        // repeating or skipping one of them.
        for (index, command) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
            log(&store, command, 1000 + (index as i64 / 2), 0);
        }

        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let page = store
                .page(&HistoryQuery::default(), cursor, 2)
                .expect("page");
            seen.extend(page.entries.iter().map(|entry| entry.command.clone()));
            cursor = page.entries.last().map(HistoryEntry::cursor);
            if !page.has_more {
                break;
            }
        }
        assert_eq!(seen, ["e", "d", "c", "b", "a"], "every row exactly once");

        let filtered = store
            .page(
                &HistoryQuery {
                    command: Some("c".into()),
                    ..HistoryQuery::default()
                },
                None,
                10,
            )
            .expect("filtered page");
        assert_eq!(filtered.entries.len(), 1);
        assert!(!filtered.has_more, "a short page ends the walk");
    }

    #[test]
    fn prefixes_and_stats_read_the_ledger() {
        let (_directory, store) = test_store();
        log(&store, "cargo build", 1000, 0);
        log(&store, "cargo test", 2000, 0);
        log(&store, "cargo build", 3000, 1);

        assert_eq!(
            store.frequent_by_prefix("cargo t", 10).expect("prefix"),
            [("cargo test".to_string(), 1)]
        );
        assert_eq!(
            store.frequent_by_prefix("cargo b", 10).expect("prefix"),
            [("cargo build".to_string(), 2)]
        );
        assert!(
            store
                .frequent_by_prefix("invalid%", 10)
                .expect("prefix")
                .is_empty(),
            "`%` is a character, not a wildcard"
        );
        assert!(
            store
                .frequent_by_prefix("invali_", 10)
                .expect("prefix")
                .is_empty(),
            "`_` is a character, not a wildcard"
        );
        assert!(
            store
                .frequent_by_prefix("CARGO", 10)
                .expect("prefix")
                .is_empty(),
            "prefix matching is case sensitive"
        );
        assert_eq!(
            store.recent_by_prefix("cargo").expect("recent"),
            Some(("cargo build".to_string(), 3000))
        );
        assert_eq!(store.recent_by_prefix("cargo_").expect("recent"), None);

        let stats = store.stats().expect("stats");
        assert_eq!(stats.total_commands, 3);
        assert_eq!(stats.unique_commands, 2);
        assert!((stats.success_rate - 66.666).abs() < 0.01);
        assert_eq!(
            stats.top_commands,
            [
                ("cargo build".to_string(), 2),
                ("cargo test".to_string(), 1)
            ]
        );
    }

    #[test]
    fn searches_list_each_command_once_and_match_wildcards_literally() {
        let (_directory, store) = test_store();
        for (at, command) in [
            (1, "ls"),
            (2, "cd x"),
            (3, "ls"),
            (4, "echo 100%"),
            (5, "echo 1000"),
        ] {
            log(&store, command, at, 0);
        }

        let listed: Vec<String> = store
            .search(&HistoryQuery::latest(10))
            .expect("search")
            .into_iter()
            .map(|entry| entry.command)
            .collect();
        assert_eq!(listed, ["echo 1000", "echo 100%", "ls", "cd x"]);

        let percent: Vec<String> = store
            .search(&HistoryQuery {
                command: Some("0%".into()),
                limit: Some(10),
                ..HistoryQuery::default()
            })
            .expect("search")
            .into_iter()
            .map(|entry| entry.command)
            .collect();
        assert_eq!(percent, ["echo 100%"], "`%` in a search is a character");
    }

    #[test]
    fn an_entry_becomes_a_pipeline_record() {
        let (_directory, store) = test_store();
        log(&store, "ls", 1, 0);
        let entry = &store.query(&HistoryQuery::default()).expect("entries")[0];
        let value = entry.to_val();
        let fshell_core::Val::Map(fields) = &value else {
            unreachable!("a history entry is a map, not {value:?}");
        };
        assert_eq!(
            fields.get(&ustr::ustr("command")),
            Some(&fshell_core::Val::String("ls".into()))
        );
        assert_eq!(
            fields.get(&ustr::ustr("invocation")),
            Some(&fshell_core::Val::String("interactive".into()))
        );
    }

    #[test]
    fn a_version_one_ledger_is_migrated_in_place() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("history.db");
        {
            let conn = Connection::open(&path).expect("open");
            conn.execute_batch(
                "CREATE TABLE history (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     command TEXT NOT NULL,
                     cwd TEXT NOT NULL,
                     timestamp INTEGER NOT NULL,
                     duration_ms INTEGER NOT NULL,
                     exit_code INTEGER,
                     hostname TEXT NOT NULL,
                     username TEXT NOT NULL,
                     session_id TEXT NOT NULL
                 );
                 CREATE INDEX idx_history_timestamp ON history(timestamp DESC);
                 INSERT INTO history
                     (command, cwd, timestamp, duration_ms, exit_code,
                      hostname, username, session_id)
                 VALUES ('legacy', '/w', 1000, 12, 0, 'h', 'u', 's');",
            )
            .expect("version 1 schema");
        }

        let store = HistoryStore::open(&path).expect("open migrated ledger");
        let entries = store.query(&HistoryQuery::default()).expect("entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].command, "legacy");
        assert_eq!(entries[0].duration_ms, Some(12));
        assert_eq!(
            entries[0].invocation,
            Invocation::Interactive,
            "a ledger that predates invocations is all prompt history"
        );

        let version: i64 = store
            .connection()
            .expect("connection")
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, SCHEMA_VERSION);
    }
}
