// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use chrono::{TimeZone, Utc};
use fshell_core::{FxIndexMap, Val};
use r2d2::ManageConnection;
use rusqlite::{Connection, params};
use std::path::PathBuf;
use std::time::Duration;
use ustr::ustr;

#[cfg(test)]
pub static TEST_DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
    pub fn to_val(&self) -> Val {
        let mut m = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        m.insert(ustr("id"), Val::Int(self.id));
        m.insert(ustr("command"), Val::String(self.command.clone()));
        m.insert(ustr("cwd"), Val::String(self.cwd.clone()));

        let datetime = Utc
            .timestamp_millis_opt(self.timestamp_ms)
            .single()
            .unwrap_or_else(Utc::now);
        m.insert(ustr("timestamp"), Val::DateTime(datetime));

        m.insert(ustr("duration_ms"), Val::Int(self.duration_ms));
        m.insert(
            ustr("exit_code"),
            match self.exit_code {
                Some(c) => Val::Int(c),
                None => Val::Null,
            },
        );
        m.insert(ustr("hostname"), Val::String(self.hostname.clone()));
        m.insert(ustr("username"), Val::String(self.username.clone()));
        m.insert(ustr("session_id"), Val::String(self.session_id.clone()));
        Val::Map(m)
    }
}

pub fn get_db_path() -> PathBuf {
    if let Ok(test_path) = std::env::var("FSH_TEST_DB_PATH") {
        return PathBuf::from(test_path);
    }
    fshell_engine::config_dir()
        .map(|d| d.join("history.db"))
        .unwrap_or_else(|| PathBuf::from(".fsh_history.db"))
}

pub fn get_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME") {
        return h;
    }
    let mut buf = [0u8; 256];
    let res = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if res == 0 {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..len]).into_owned()
    } else {
        "unknown".to_string()
    }
}

#[derive(Clone)]
struct SqliteConnManager {
    path: PathBuf,
}

impl ManageConnection for SqliteConnManager {
    type Connection = Connection;
    type Error = rusqlite::Error;

    fn connect(&self) -> Result<Self::Connection, Self::Error> {
        let conn = Connection::open(&self.path)?;
        // synchronous is connection-local, unlike the persistent WAL mode.
        // Setting it only in init_db left other pooled connections at FULL,
        // adding an fsync to each interactive history insert/update.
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

use fshell_core::lock::{Mutex, RwLock};

static DB_POOL: Mutex<Option<r2d2::Pool<SqliteConnManager>>> = Mutex::new(None);
static RECENT_COMMANDS_CACHE: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
static HISTORY_MEM_CACHE: RwLock<Option<Vec<String>>> = RwLock::new(None);
const HISTORY_MEM_CACHE_CAPACITY: usize = 5000;

/// Ensure the in-memory history cache is populated from SQLite.
pub fn ensure_history_mem_cache() {
    populate_history_mem_cache();
}

/// Fill the cache from the database without holding its lock across the query.
///
/// A database load takes the connection pool's lock, and
/// [`clear_connection_cache`] takes the pool first and this cache second.
/// Holding the cache's write lock while loading would invert that order and
/// deadlock the two.
fn populate_history_mem_cache() {
    if HISTORY_MEM_CACHE.read().is_some() {
        return;
    }
    let commands = load_recent_commands_from_db(HISTORY_MEM_CACHE_CAPACITY);
    let mut guard = HISTORY_MEM_CACHE.write();
    if guard.is_none() {
        *guard = Some(commands);
    }
}

fn load_recent_commands_from_db(limit: usize) -> Vec<String> {
    with_db_conn(|conn| {
        let mut stmt = conn
            .prepare("SELECT command FROM history ORDER BY id DESC")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        // Most recent first, each command once: its latest use places it.
        let mut seen = std::collections::HashSet::new();
        let mut cmds = Vec::new();
        for cmd in rows.flatten() {
            let trimmed = cmd.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                cmds.push(trimmed.to_string());
                if cmds.len() == limit {
                    break;
                }
            }
        }
        Ok(cmds)
    })
    .unwrap_or_default()
}

pub fn clear_history_mem_cache() {
    let mut guard = HISTORY_MEM_CACHE.write();
    *guard = None;
}

pub fn record_command_in_memory(command: &str) {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return;
    }
    populate_history_mem_cache();
    let mut guard = HISTORY_MEM_CACHE.write();
    if let Some(ref mut cmds) = *guard {
        if cmds.first().map(|s| s.as_str()) == Some(trimmed) {
            return;
        }
        if let Some(pos) = cmds.iter().position(|c| c == trimmed) {
            cmds.remove(pos);
        }
        cmds.insert(0, trimmed.to_string());
        if cmds.len() > HISTORY_MEM_CACHE_CAPACITY {
            cmds.truncate(HISTORY_MEM_CACHE_CAPACITY);
        }
    }
}

/// Query the in-memory history cache for a command starting with `prefix`.
/// Returns the suffix matching `prefix` (i.e. `command[prefix.len()..]`).
///
/// Guaranteed zero disk I/O and zero SQLite queries on the keystroke hot path.
pub fn query_history_hint(prefix: &str) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }
    // Fast path: try read lock on initialized cache
    {
        let guard = HISTORY_MEM_CACHE.read();
        if let Some(ref cmds) = *guard {
            for cmd in cmds {
                if cmd.starts_with(prefix) && cmd.len() > prefix.len() {
                    return Some(cmd[prefix.len()..].to_string());
                }
            }
            return None;
        }
    }

    // Slow path: populate once
    ensure_history_mem_cache();
    let guard = HISTORY_MEM_CACHE.read();
    if let Some(ref cmds) = *guard {
        for cmd in cmds {
            if cmd.starts_with(prefix) && cmd.len() > prefix.len() {
                return Some(cmd[prefix.len()..].to_string());
            }
        }
    }
    None
}

pub fn get_recent_commands_cached() -> std::collections::HashSet<String> {
    {
        let guard = RECENT_COMMANDS_CACHE.lock();
        if let Some(ref cached) = *guard {
            return cached.clone();
        }
    }

    let entries = query_history(Some(50), None, None, None, None, None).unwrap_or_default();
    let set: std::collections::HashSet<String> = entries.into_iter().map(|e| e.command).collect();

    let mut guard = RECENT_COMMANDS_CACHE.lock();
    *guard = Some(set.clone());
    set
}

fn get_pool() -> Result<r2d2::Pool<SqliteConnManager>, String> {
    let mut guard = DB_POOL.lock();
    if let Some(ref pool) = *guard {
        return Ok(pool.clone());
    }
    let path = get_db_path();
    let manager = SqliteConnManager { path };
    // Never abort the process because history storage is unavailable (a
    // read-only or full config directory, or a directory in place of the
    // file). Building the pool eagerly connects, so surface the failure and
    // let callers degrade to "history disabled" instead of killing the shell.
    // One connection opens now; the rest only if callers overlap.
    let pool = r2d2::Pool::builder()
        .max_size(4)
        .min_idle(Some(1))
        .connection_timeout(Duration::from_secs(5))
        .build(manager)
        .map_err(|e| format!("failed to create SQLite connection pool: {e}"))?;
    let cloned = pool.clone();
    *guard = Some(pool);
    Ok(cloned)
}

pub fn clear_connection_cache() {
    let mut cache = DB_POOL.lock();
    *cache = None;
    let mut mem_cache = HISTORY_MEM_CACHE.write();
    *mem_cache = None;
    let mut recent = RECENT_COMMANDS_CACHE.lock();
    *recent = None;
}

pub fn with_db_conn<F, R>(f: F) -> Result<R, String>
where
    F: FnOnce(&Connection) -> Result<R, String>,
{
    let pool = get_pool()?;
    let conn = pool.get().map_err(|e| e.to_string())?;
    f(&conn)
}

pub fn init_db() -> Result<(), String> {
    let pool = get_pool()?;
    let conn = pool.get().map_err(|e| e.to_string())?;
    let _ = conn.execute("PRAGMA journal_mode=WAL", []);
    conn.execute(
        "CREATE TABLE IF NOT EXISTS history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            command TEXT NOT NULL,
            cwd TEXT NOT NULL,
            timestamp INTEGER NOT NULL, -- milliseconds since epoch
            duration_ms INTEGER NOT NULL,
            exit_code INTEGER,
            hostname TEXT NOT NULL,
            username TEXT NOT NULL,
            session_id TEXT NOT NULL
        )",
        [],
    )
    .map_err(|e| e.to_string())?;

    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_history_command ON history(command)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_history_exit_code_command ON history(exit_code, command)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_history_timestamp ON history(timestamp DESC)",
        [],
    );

    ensure_history_mem_cache();

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn log_command(
    command: &str,
    cwd: &str,
    timestamp_ms: i64,
    duration_ms: i64,
    exit_code: Option<i64>,
    hostname: &str,
    username: &str,
    session_id: &str,
) -> Result<i64, String> {
    {
        let mut guard = RECENT_COMMANDS_CACHE.lock();
        *guard = None;
    }
    record_command_in_memory(command);
    with_db_conn(|conn| {
        conn.execute(
            "INSERT INTO history (command, cwd, timestamp, duration_ms, exit_code, hostname, username, session_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                command,
                cwd,
                timestamp_ms,
                duration_ms,
                exit_code,
                hostname,
                username,
                session_id,
            ],
        ).map_err(|e| e.to_string())?;
        let id = conn.last_insert_rowid();
        Ok(id)
    })
}

/// Update an existing history entry with the actual duration and exit code.
/// Called after command execution completes to overwrite the placeholder values
/// that were set before execution (to protect commands like `reload -bd` that
/// replace the process before any async logging can run).
pub fn update_history_entry(id: i64, duration_ms: i64, exit_code: i64) -> Result<(), String> {
    with_db_conn(|conn| {
        conn.execute(
            "UPDATE history SET duration_ms = ?1, exit_code = ?2 WHERE id = ?3",
            params![duration_ms, exit_code, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })
}

/// Delete a single history entry by its ID.
pub fn delete_history_entry(id: i64) -> Result<(), String> {
    clear_history_mem_cache();
    with_db_conn(|conn| {
        conn.execute("DELETE FROM history WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    })
}

/// The `WHERE` clause and parameters selecting history rows. A command
/// filter is a substring: its `%`, `_` and `\` match themselves.
fn history_filter(
    filter_command: Option<&str>,
    filter_cwd: Option<&str>,
    filter_session: Option<&str>,
    filter_host: Option<&str>,
    filter_exit: Option<i64>,
) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
    let mut clause = "WHERE 1=1".to_string();
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(cmd) = filter_command {
        let escaped = cmd
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        clause.push_str(" AND command LIKE ? ESCAPE '\\'");
        params.push(Box::new(format!("%{escaped}%")));
    }
    if let Some(cwd) = filter_cwd {
        clause.push_str(" AND cwd = ?");
        params.push(Box::new(cwd.to_string()));
    }
    if let Some(sess) = filter_session {
        clause.push_str(" AND session_id = ?");
        params.push(Box::new(sess.to_string()));
    }
    if let Some(host) = filter_host {
        clause.push_str(" AND hostname = ?");
        params.push(Box::new(host.to_string()));
    }
    if let Some(exit) = filter_exit {
        clause.push_str(" AND exit_code = ?");
        params.push(Box::new(exit));
    }
    (clause, params)
}

fn select_entries(
    conn: &Connection,
    query: &str,
    params: &[Box<dyn rusqlite::ToSql>],
) -> Result<Vec<HistoryEntry>, String> {
    let mut stmt = conn.prepare(query).map_err(|e| e.to_string())?;
    let params: Vec<&dyn rusqlite::ToSql> = params.iter().map(|b| b.as_ref()).collect();
    let rows = stmt
        .query_map(&params[..], |row| {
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
            })
        })
        .map_err(|e| e.to_string())?;
    rows.map(|r| r.map_err(|e| e.to_string())).collect()
}

const ENTRY_COLUMNS: &str =
    "id, command, cwd, timestamp, duration_ms, exit_code, hostname, username, session_id";

pub fn query_history(
    limit: Option<usize>,
    filter_command: Option<&str>,
    filter_cwd: Option<&str>,
    filter_session: Option<&str>,
    filter_host: Option<&str>,
    filter_exit: Option<i64>,
) -> Result<Vec<HistoryEntry>, String> {
    let (clause, params) = history_filter(
        filter_command,
        filter_cwd,
        filter_session,
        filter_host,
        filter_exit,
    );
    let mut query = format!("SELECT {ENTRY_COLUMNS} FROM history {clause} ORDER BY timestamp DESC");
    if let Some(lim) = limit {
        query.push_str(&format!(" LIMIT {lim}"));
    }
    with_db_conn(|conn| select_entries(conn, &query, &params))
}

/// Like [`query_history`], but each distinct command once, as its most recent
/// entry: what a history search lists.
pub fn search_history(
    limit: usize,
    filter_command: Option<&str>,
    filter_cwd: Option<&str>,
    filter_session: Option<&str>,
    filter_host: Option<&str>,
) -> Result<Vec<HistoryEntry>, String> {
    let (clause, params) = history_filter(
        filter_command,
        filter_cwd,
        filter_session,
        filter_host,
        None,
    );
    let query = format!(
        "SELECT {ENTRY_COLUMNS} FROM history WHERE id IN \
         (SELECT MAX(id) FROM history {clause} GROUP BY command) \
         ORDER BY timestamp DESC LIMIT {limit}"
    );
    with_db_conn(|conn| select_entries(conn, &query, &params))
}

#[derive(Debug, Clone)]
pub struct HistoryStats {
    pub total_commands: i64,
    pub unique_commands: i64,
    pub success_rate: f64,
    pub top_commands: Vec<(String, i64)>,
}

/// Query frequently used commands starting with `prefix` exactly, for
/// autocomplete suggestions.
pub fn query_frequent_by_prefix(prefix: &str, limit: usize) -> Result<Vec<(String, i64)>, String> {
    with_db_conn(|conn| {
        let mut stmt = conn
            .prepare(
                "SELECT command, COUNT(*) as freq \
                 FROM history \
                 WHERE substr(command, 1, length(?1)) = ?1 \
                 GROUP BY command \
                 ORDER BY freq DESC, MAX(timestamp) DESC \
                 LIMIT ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![prefix, limit as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?;
        let mut results = Vec::new();
        for r in rows {
            results.push(r.map_err(|e| e.to_string())?);
        }
        Ok(results)
    })
}

/// Distinct commands starting with `prefix`, most recent first, for arrow-key
/// navigation. Answered from the in-memory index: no database query runs on
/// a keystroke. A `limit` of 0 returns every match.
pub fn query_history_prefix(prefix: &str, limit: usize) -> Result<Vec<String>, String> {
    ensure_history_mem_cache();
    let guard = HISTORY_MEM_CACHE.read();
    let matching = guard
        .iter()
        .flatten()
        .filter(|cmd| cmd.starts_with(prefix))
        .cloned();
    Ok(if limit > 0 {
        matching.take(limit).collect()
    } else {
        matching.collect()
    })
}

/// Query the most recent command matching a prefix, for inline hints (ghost text).
/// Returns (command, timestamp_ms) of the most recent match.
pub fn query_recent_by_prefix(prefix: &str) -> Result<Option<(String, i64)>, String> {
    with_db_conn(|conn| {
        let mut stmt = conn
            .prepare(
                "SELECT command, timestamp \
                 FROM history \
                 WHERE substr(command, 1, length(?1)) = ?1 \
                 ORDER BY timestamp DESC \
                 LIMIT 1",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query_map(params![prefix], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?;
        match rows.next() {
            Some(Ok(row)) => Ok(Some(row)),
            _ => Ok(None),
        }
    })
}

pub fn get_stats() -> Result<HistoryStats, String> {
    with_db_conn(|conn| {
        let total_commands: i64 = conn
            .query_row("SELECT COUNT(*) FROM history", [], |row| row.get(0))
            .unwrap_or(0);

        let unique_commands: i64 = conn
            .query_row("SELECT COUNT(DISTINCT command) FROM history", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);

        let successful: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM history WHERE exit_code = 0",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        let success_rate = if total_commands > 0 {
            (successful as f64 / total_commands as f64) * 100.0
        } else {
            0.0
        };

        let mut stmt = conn.prepare("SELECT command, COUNT(*) as cnt FROM history GROUP BY command ORDER BY cnt DESC LIMIT 5")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?;

        let mut top_commands = Vec::new();
        for r in rows {
            top_commands.push(r.map_err(|e| e.to_string())?);
        }

        Ok(HistoryStats {
            total_commands,
            unique_commands,
            success_rate,
            top_commands,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_core::{remove_var, set_var};

    #[test]
    fn all_pooled_connections_use_normal_synchronous_mode() {
        let dir = tempfile::tempdir().unwrap();
        let manager = SqliteConnManager {
            path: dir.path().join("history.db"),
        };
        let pool = r2d2::Pool::builder().max_size(4).build(manager).unwrap();
        // Keep every checkout alive so this inspects four distinct connections.
        let connections: Vec<_> = (0..4).map(|_| pool.get().unwrap()).collect();
        for conn in connections {
            let mode: i64 = conn
                .query_row("PRAGMA synchronous", [], |row| row.get(0))
                .unwrap();
            assert_eq!(mode, 1, "each history connection must use NORMAL, not FULL");
        }
    }

    #[test]
    fn test_sqlite_history_flow() {
        let _lock = TEST_DB_LOCK.blocking_lock();
        let temp_dir = std::env::temp_dir();
        let test_db_file = temp_dir.join(format!(
            "fshell_test_hist_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));

        set_var("FSH_TEST_DB_PATH", &test_db_file.to_string_lossy());
        clear_connection_cache();

        // 1. Init
        init_db().unwrap();

        // 2. Log some commands
        log_command(
            "cargo build",
            "/workspace",
            1000,
            150,
            Some(0),
            "myhost",
            "myuser",
            "sess1",
        )
        .unwrap();
        log_command(
            "cargo test",
            "/workspace",
            2000,
            320,
            Some(0),
            "myhost",
            "myuser",
            "sess1",
        )
        .unwrap();
        log_command(
            "invalid_cmd",
            "/workspace",
            3000,
            50,
            Some(1),
            "myhost",
            "myuser",
            "sess1",
        )
        .unwrap();
        log_command(
            "cd ..",
            "/home",
            4000,
            10,
            Some(0),
            "otherhost",
            "myuser",
            "sess2",
        )
        .unwrap();

        // 3. Query all
        let all = query_history(None, None, None, None, None, None).unwrap();
        assert_eq!(all.len(), 4);

        // Ordered by timestamp DESC
        assert_eq!(all[0].command, "cd ..");
        assert_eq!(all[1].command, "invalid_cmd");

        // 4. Query with command filter
        let cargo_cmds = query_history(None, Some("cargo"), None, None, None, None).unwrap();
        assert_eq!(cargo_cmds.len(), 2);

        // 5. Query with exit filter
        let successful_cmds = query_history(None, None, None, None, None, Some(0)).unwrap();
        assert_eq!(successful_cmds.len(), 3);

        // 6. Query with session filter
        let sess2_cmds = query_history(None, None, None, Some("sess2"), None, None).unwrap();
        assert_eq!(sess2_cmds.len(), 1);
        assert_eq!(sess2_cmds[0].command, "cd ..");

        // 7. Prefix queries match the prefix exactly: `_` and `%` are not
        //    wildcards and case is significant.
        assert_eq!(
            query_frequent_by_prefix("cargo t", 10).unwrap(),
            [("cargo test".to_string(), 1)]
        );
        assert!(query_frequent_by_prefix("invalid%", 10).unwrap().is_empty());
        assert!(query_frequent_by_prefix("invali_", 10).unwrap().is_empty());
        assert!(query_frequent_by_prefix("CARGO", 10).unwrap().is_empty());
        assert_eq!(
            query_recent_by_prefix("cargo").unwrap(),
            Some(("cargo test".to_string(), 2000))
        );
        assert_eq!(query_recent_by_prefix("cargo_").unwrap(), None);

        // 8. Stats
        let stats = get_stats().unwrap();
        assert_eq!(stats.total_commands, 4);
        assert_eq!(stats.unique_commands, 4);
        assert_eq!(stats.success_rate, 75.0);
        assert_eq!(stats.top_commands.len(), 4);

        // Clean up
        clear_connection_cache();
        let _ = std::fs::remove_file(test_db_file);
        remove_var("FSH_TEST_DB_PATH");
    }

    #[test]
    fn test_in_memory_history_cache() {
        let _guard = TEST_DB_LOCK.blocking_lock();
        clear_history_mem_cache();
        record_command_in_memory("__test_cmd_prefix_build --release");
        record_command_in_memory("__test_cmd_prefix_test -p fshell-repl");

        assert_eq!(
            query_history_hint("__test_cmd_prefix_b"),
            Some("uild --release".to_string())
        );
        assert_eq!(
            query_history_hint("__test_cmd_prefix_t"),
            Some("est -p fshell-repl".to_string())
        );
        assert_eq!(query_history_hint("__test_cmd_nonexistent"), None);

        let prefix_matches =
            query_history_prefix("__test_cmd_prefix_", 10).expect("prefix query should succeed");
        assert_eq!(prefix_matches.len(), 2);
        assert_eq!(prefix_matches[0], "__test_cmd_prefix_test -p fshell-repl");
        assert_eq!(prefix_matches[1], "__test_cmd_prefix_build --release");

        clear_history_mem_cache();
    }

    #[test]
    fn searches_list_each_command_once_and_match_wildcards_literally() {
        let _lock = TEST_DB_LOCK.blocking_lock();
        let db = tempfile::NamedTempFile::new().unwrap();
        set_var("FSH_TEST_DB_PATH", &db.path().to_string_lossy());
        clear_connection_cache();
        init_db().unwrap();
        for (at, command) in [
            (1, "ls"),
            (2, "cd x"),
            (3, "ls"),
            (4, "echo 100%"),
            (5, "echo 1000"),
        ] {
            log_command(command, "/w", at, 1, Some(0), "h", "u", "s").unwrap();
        }
        clear_history_mem_cache();

        let listed: Vec<String> = search_history(10, None, None, None, None)
            .unwrap()
            .into_iter()
            .map(|e| e.command)
            .collect();
        assert_eq!(listed, ["echo 1000", "echo 100%", "ls", "cd x"]);
        assert_eq!(
            query_history_prefix("", 0).unwrap(),
            ["echo 1000", "echo 100%", "ls", "cd x"],
            "up-arrow recall is distinct too"
        );
        let percent: Vec<String> = search_history(10, Some("0%"), None, None, None)
            .unwrap()
            .into_iter()
            .map(|e| e.command)
            .collect();
        assert_eq!(percent, ["echo 100%"], "`%` in a search is a character");

        clear_connection_cache();
        remove_var("FSH_TEST_DB_PATH");
    }
}
