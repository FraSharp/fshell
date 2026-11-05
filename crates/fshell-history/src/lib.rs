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
///
/// `HOSTNAME` is what a container or a shell started from a preset environment
/// reports; it wins because `gethostname` can return a name the user never sees
/// (a machine ID, or a name assigned after the environment was built).
pub fn hostname() -> String {
    if let Ok(host) = std::env::var("HOSTNAME")
        && !host.is_empty()
    {
        return host;
    }
    let mut buffer = [0u8; 256];
    // SAFETY: `buffer` is a valid, writable buffer of exactly the length passed
    // with it, and `gethostname` writes at most that many bytes.
    let result = unsafe {
        libc::gethostname(
            buffer.as_mut_ptr().cast::<libc::c_char>(),
            buffer.len() as libc::size_t,
        )
    };
    if result != 0 {
        return "unknown".to_string();
    }
    let length = buffer
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..length]).into_owned()
}

static SHARED: Mutex<Option<Arc<HistoryStore>>> = Mutex::new(None);

/// Open the ledger at its default path and install it for this process.
///
/// Every entry point calls this once; a second call returns the handle the
/// first one installed.
pub fn init() -> Result<Arc<HistoryStore>, HistoryError> {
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
