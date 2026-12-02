// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Write or print `docs/BUILTINS.md` from the registered command specifications.
//!
//! The `builtin_reference` library specification compares the committed file
//! with this output, so the reference cannot drift from the commands.

use std::io::{self, Write};
use std::path::PathBuf;

fn usage() -> io::Error {
    io::Error::other("usage: builtin-reference [--write PATH]")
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
    let env = fshell_engine::Env::for_command();
    fshell_builtins::init(&env);
    fshell_bridge::init(&env);
    let markdown = fshell_engine::command::reference::markdown(&env);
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
