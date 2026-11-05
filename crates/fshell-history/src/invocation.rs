// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Recording a one-shot invocation (`-c`, a script) without delaying it.
//!
//! Opening the ledger means connecting to SQLite and checking its schema,
//! which costs more than many one-shot commands take to run. Nothing the
//! command does depends on its own history row, so a worker thread opens the
//! store and inserts the row while the command runs, and the process joins it
//! only to record how the command ended.

use crate::{HistoryError, HistoryStore, Invocation, NewEntry, Origin};
use fshell_core::lock::Mutex;
use std::thread::JoinHandle;
use std::time::Instant;

/// The open store and the row it holds for this invocation, or `None` when
/// the row could not be written.
type Recorded = Result<Option<(HistoryStore, i64)>, HistoryError>;

struct Pending {
    worker: JoinHandle<Recorded>,
    started: Instant,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

/// Start recording this process's invocation of `command`.
///
/// The row is written in the background; [`end_invocation`] completes it.
pub fn begin_invocation(command: String, invocation: Invocation, origin: Origin) {
    let timestamp_ms = crate::now_ms();
    let worker = std::thread::spawn(move || -> Recorded {
        let path = crate::default_path().ok_or(HistoryError::NoPath)?;
        let store = HistoryStore::open(path)?;
        let id = store
            .record(&NewEntry {
                command: &command,
                timestamp_ms,
                invocation,
                origin: &origin,
            })
            .ok()
            .map(|run| run.id());
        Ok(id.map(|id| (store, id)))
    });
    *PENDING.lock() = Some(Pending {
        worker,
        started: Instant::now(),
    });
}

/// Wait for the row [`begin_invocation`] is writing and complete it with
/// `exit_code`. `None` leaves it open, as a command that never reported its
/// end. Calling it again, or without a recording, does nothing.
///
/// Recording is best-effort: a ledger that cannot be opened is reported, and
/// never changes the command's outcome.
pub fn end_invocation(exit_code: Option<i64>) {
    let Some(pending) = PENDING.lock().take() else {
        return;
    };
    match pending.worker.join() {
        Ok(Ok(Some((store, id)))) => {
            if let Some(exit_code) = exit_code {
                let duration_ms =
                    i64::try_from(pending.started.elapsed().as_millis()).unwrap_or(i64::MAX);
                let _ = store.finish(id, duration_ms, exit_code);
            }
        }
        Ok(Ok(None)) | Err(_) => {}
        Ok(Err(error)) => eprintln!("warning: command history disabled: {error}"),
    }
}
