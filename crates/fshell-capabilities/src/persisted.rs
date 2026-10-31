// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Capabilities the user granted "always", kept across sessions in
//! `caps.json` in the configuration directory.
//!
//! The file holds only those decisions. Grants a session makes for itself
//! (the working directory, auto-grants, "grant once") never reach it.

use fshell_core::ResourceHandle;
use std::collections::HashSet;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

fn path() -> Option<PathBuf> {
    fshell_core::env_utils::resolve_config_dir().map(|dir| dir.join("caps.json"))
}

/// The persisted grants; an absent or unreadable file holds none.
pub fn load() -> HashSet<ResourceHandle> {
    path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|content| serde_json::from_str(&content).ok())
        .unwrap_or_default()
}

/// Persist one more grant.
pub fn add(handle: &ResourceHandle) -> io::Result<()> {
    update(|grants| {
        grants.insert(handle.clone());
    })
}

/// Forget one persisted grant.
pub fn remove(handle: &ResourceHandle) -> io::Result<()> {
    update(|grants| {
        grants.remove(handle);
    })
}

/// Forget every persisted grant.
pub fn clear() -> io::Result<()> {
    update(HashSet::clear)
}

/// Read, change and atomically replace the file under an exclusive lock, so
/// concurrent sessions merge their decisions instead of overwriting them.
fn update(change: impl FnOnce(&mut HashSet<ResourceHandle>)) -> io::Result<()> {
    let path = path().ok_or_else(|| io::Error::other("no configuration directory"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path.with_extension("lock"))?;
    // SAFETY: `flock` on a descriptor this function owns; closing it releases
    // the lock on every return path.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut grants = load();
    change(&mut grants);
    let content = serde_json::to_vec(&grants).map_err(io::Error::other)?;
    let staged = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&staged)?;
    file.write_all(&content)?;
    file.sync_all()?;
    std::fs::rename(&staged, &path)
}
