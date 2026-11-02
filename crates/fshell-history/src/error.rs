// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use thiserror::Error;

/// Why the ledger could not be read or written.
///
/// Recording is best-effort by design: a shell whose history is unavailable
/// still runs commands. Callers that show history to the user surface these.
#[derive(Debug, Error)]
pub enum HistoryError {
    #[error("history database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("history connection pool: {0}")]
    Pool(#[from] r2d2::Error),
    #[error("no configuration directory to hold the history database")]
    NoPath,
    #[error("the command ledger is not open")]
    Unavailable,
}
