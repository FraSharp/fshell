// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Write or print `docs/ERRORS.md` from the live and retired code tables.
//!
//! The runner passes this instrument's path as `FSHELL_TEST_ERROR_INDEX`; the
//! library specifications compare its output with the committed index.

use std::io::{self, Write};
use std::path::PathBuf;

fn usage() -> io::Error {
    io::Error::other("usage: error-index [--write PATH]")
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut write: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--write" => {
                let path = args.next().ok_or_else(usage)?;
                write = Some(PathBuf::from(path));
            }
            _ => return Err(usage()),
        }
    }
    let markdown = fshell_core::diagnostic::index::markdown();
    match write {
        Some(path) => {
            let temporary = path.with_extension("md.tmp");
            std::fs::write(&temporary, markdown)?;
            std::fs::rename(&temporary, &path)?;
        }
        None => io::stdout().write_all(markdown.as_bytes())?,
    }
    Ok(())
}
