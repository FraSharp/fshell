// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Capabilities the user granted "always", kept across sessions in
//! `caps.json` in the configuration directory.
//!
//! The file holds only those decisions. Grants a session makes for itself
//! (the working directory, auto-grants, "grant once") never reach it.

use crate::CapsRegistry;
use fshell_core::ResourceHandle;
use std::collections::HashSet;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

fn path() -> Option<PathBuf> {
    fshell_core::env_utils::resolve_config_dir().map(|dir| dir.join("caps.json"))
}

/// The persisted grants, or why `caps.json` could not be read.
///
/// A missing file holds no grant; a file that cannot be read or parsed is an
/// error the caller reports, never an empty set: a shell that silently forgot
/// every saved decision would be lying about what it enforces.
pub fn load() -> Result<HashSet<ResourceHandle>, String> {
    let Some(path) = path() else {
        return Ok(HashSet::new());
    };
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    serde_json::from_str(&content).map_err(|error| format!("{}: {error}", path.display()))
}

impl CapsRegistry {
    /// Create registry with default interactive credentials derived from $PWD
    /// context, and the grants `persisted` holds — what `caps.json` held when
    /// the caller read it.
    ///
    /// The caller reads the file because it reports why it could not, once per
    /// invocation: the registry starts without those grants rather than keeping
    /// a problem to itself.
    pub fn new_with_defaults(
        pwd: PathBuf,
        persisted: impl IntoIterator<Item = ResourceHandle>,
    ) -> Self {
        let mut registry = Self::new();
        registry.grant(ResourceHandle::ReadDir(pwd.clone()));
        registry.grant(ResourceHandle::WriteDir(pwd.clone()));
        registry.grant(ResourceHandle::ReadFile(pwd.clone()));
        registry.grant(ResourceHandle::WriteFile(pwd));
        registry.grant(ResourceHandle::ProcessSpawn); // Spawning external binaries permitted by default in interactive

        registry.held.extend(persisted);
        registry
    }

    /// Enforce strictly: hold exactly `grants`, what the user granted
    /// "always". A registry that cannot know them holds nothing.
    ///
    /// A sealed registry is already strict and keeps what it holds.
    pub fn enter_strict_mode(&mut self, grants: HashSet<ResourceHandle>) {
        if self.sealed {
            return;
        }
        self.strict_mode = true;
        self.held = grants;
    }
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
    // A file that does not parse is never replaced: its grants are what the
    // user saved, and rewriting it would drop them silently.
    let mut grants =
        load().map_err(|error| io::Error::other(format!("{error}; nothing was saved")))?;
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
