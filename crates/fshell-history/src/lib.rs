// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The command ledger: what the shell ran, where, and how it ended.
//!
//! One SQLite database file holds every recorded command. A [`HistoryStore`]
//! is a handle to such a file, so tests and tools open their own; the shell
//! installs a single process-wide handle with [`init`] and reads it back with
//! [`shared`]. A one-shot process records its invocation with
//! [`begin_invocation`] and [`end_invocation`] instead, off its critical path.
//!
//! Recording happens from two places and neither owns the other: the
//! interactive loop logs the line the user typed, and the one-shot entry
//! points (`-c`, scripts) log their invocation. Both go through the same
//! store, so one database answers "what did this machine run?" regardless of
//! who asked for it.

mod entry;
mod error;
mod invocation;
mod origin;
mod store;

pub use entry::{HistoryEntry, Invocation};
pub use error::HistoryError;
pub use invocation::{begin_invocation, end_invocation};
pub use origin::Origin;
pub use store::{
    HistoryCursor, HistoryPage, HistoryQuery, HistoryStats, HistoryStore, NewEntry, Run,
};

use fshell_core::lock::Mutex;
use std::path::PathBuf;
use std::sync::Arc;

/// Where the shell keeps its ledger: `<config dir>/history.db`.
pub fn default_path() -> Option<PathBuf> {
    fshell_engine::config_dir().map(|dir| dir.join("history.db"))
}

/// Milliseconds since the Unix epoch, as recorded with every command.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .unwrap_or(0)
}

/// The user that ran a command.
pub fn username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

/// The name recorded as the origin of a command.
pub fn hostname() -> String {
    fshell_engine::special_vars::hostname().unwrap_or_else(|| "unknown".to_string())
}

static SHARED: Mutex<Option<Arc<HistoryStore>>> = Mutex::new(None);

/// Open the ledger at its default path and install it for this process.
///
/// Every entry point calls this once; a second call returns the handle the
/// first one installed. A one-shot invocation's own row is in the ledger
/// before this returns, so what the invocation reads includes itself.
pub fn init() -> Result<Arc<HistoryStore>, HistoryError> {
    invocation::wait_for_invocation();
    if let Some(store) = shared() {
        return Ok(store);
    }
    let path = default_path().ok_or(HistoryError::NoPath)?;
    init_at(path)
}

/// [`init`], for an explicit database file: tools that keep their own ledger,
/// and tests, which must never open the user's.
pub fn init_at(path: PathBuf) -> Result<Arc<HistoryStore>, HistoryError> {
    // Opening runs the schema and queries the file, so it happens before the
    // handle is published: another thread must never see a half-open store.
    let store = Arc::new(HistoryStore::open(path)?);
    *SHARED.lock() = Some(Arc::clone(&store));
    Ok(store)
}

/// The ledger this process records into, once [`init`] has run.
pub fn shared() -> Option<Arc<HistoryStore>> {
    SHARED.lock().clone()
}

/// Forget the process-wide handle. Later [`init`] calls open the file again.
pub fn reset_shared() {
    *SHARED.lock() = None;
}
