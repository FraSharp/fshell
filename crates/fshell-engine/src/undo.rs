// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The undo journal: before a redirection writes to a file, the shell records
//! what the file held, and `undo` puts back the files the most recent command
//! wrote, provided nothing has changed them since.
//!
//! The journal is `<config dir>/undo`, one directory per step: a line typed at
//! the prompt or a `-c` command. Every process of a step adds entries to its
//! directory, the shell that began it and the child shells it starts for
//! subshells and background lists alike. Once the command finishes, the shell
//! that began the step seals it with a record of each file's state at that
//! moment; `undo` restores only a sealed step whose files still match it.

use fshell_core::lock::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// How many sealed steps the journal keeps.
const KEPT_STEPS: usize = 50;
const RECORD: &str = "step.json";

/// What a redirection is about to do to its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    /// The file's content may change anywhere: `>`, `>|`, `<>`.
    Overwrite,
    /// Bytes are added at its end: `>>`.
    Append,
}

struct Step {
    dir: PathBuf,
    /// The command line, for the shell that began the step; a child shell that
    /// joined it has none and leaves the sealing to its parent.
    command: Option<String>,
    preserved: HashSet<PathBuf>,
}

static STEP: Mutex<Option<Step>> = Mutex::new(None);

#[derive(Debug, Serialize, Deserialize)]
enum Before {
    Absent,
    Length(u64),
    Content,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    Absent,
    File {
        ino: u64,
        len: u64,
        mtime: i64,
        mtime_nsec: i64,
    },
}

impl State {
    fn of(path: &Path) -> Self {
        std::fs::metadata(path).map_or(State::Absent, |m| State::File {
            ino: m.ino(),
            len: m.len(),
            mtime: m.mtime(),
            mtime_nsec: m.mtime_nsec(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    before: Before,
    /// The copy of the file's content, beside the entry in the step directory.
    data: Option<String>,
    /// When the file was last modified before the step, put back with its
    /// content so an older step still finds the file as it left it.
    #[serde(default)]
    modified: Option<std::time::SystemTime>,
    /// The file's state when the step was sealed.
    after: Option<State>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    command: String,
    entries: Vec<Entry>,
}

/// What `undo` did to one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restoration {
    /// Its earlier content is back.
    Restored,
    /// What was appended to it is gone.
    Truncated,
    /// The step created it, so it is removed.
    Removed,
}

/// The step `undo` reverted.
#[derive(Debug)]
pub struct Undone {
    pub command: String,
    pub files: Vec<(PathBuf, Restoration)>,
}

#[derive(Debug, thiserror::Error)]
pub enum UndoError {
    #[error("nothing to undo")]
    Nothing,
    #[error(
        "`{command}` cannot be undone: {} changed since it ran",
        .paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
    )]
    Changed {
        command: String,
        paths: Vec<PathBuf>,
    },
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("unreadable journal record: {0}")]
    Record(#[from] serde_json::Error),
}

fn root() -> Option<PathBuf> {
    crate::config_dir().map(|dir| dir.join("undo"))
}

fn unique(prefix: u128) -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    format!(
        "{prefix:020}-{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}

/// Begin the step for `command`: the redirections it performs are journaled
/// until [`finish_step`].
pub fn begin_step(command: &str) {
    let Some(root) = root() else { return };
    *STEP.lock() = Some(Step {
        dir: root.join(unique(now_nanos())),
        command: Some(command.to_string()),
        preserved: HashSet::new(),
    });
}

/// The directory of the step in progress, for a child shell to [`join_step`].
pub fn current_step() -> Option<PathBuf> {
    STEP.lock().as_ref().map(|step| step.dir.clone())
}

/// Journal this process's redirections into the parent's step at `dir`.
pub fn join_step(dir: PathBuf) {
    *STEP.lock() = Some(Step {
        dir,
        command: None,
        preserved: HashSet::new(),
    });
}

/// Record what `path` holds before a redirection does `write` to it. Outside
/// a step, and for anything but a regular file or a missing one, it does
/// nothing.
pub fn preserve(path: &Path, write: Write) -> io::Result<()> {
    let mut guard = STEP.lock();
    let Some(step) = guard.as_mut() else {
        return Ok(());
    };
    if step.preserved.contains(path) {
        return Ok(());
    }
    let metadata = std::fs::metadata(path);
    let modified = metadata.as_ref().ok().and_then(|m| m.modified().ok());
    let before = match metadata {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Before::Absent,
        Ok(metadata) if metadata.is_file() => match write {
            Write::Append => Before::Length(metadata.len()),
            Write::Overwrite => Before::Content,
        },
        // Not a file the redirection can change, or one it cannot reach
        // either, so its own open reports the failure.
        _ => return Ok(()),
    };
    std::fs::create_dir_all(&step.dir)?;
    let stem = unique(now_nanos());
    let data = matches!(before, Before::Content).then(|| format!("{stem}.data"));
    if let Some(data) = &data {
        std::fs::copy(path, step.dir.join(data))?;
    }
    let entry = Entry {
        path: path.to_path_buf(),
        before,
        data,
        modified,
        after: None,
    };
    std::fs::write(
        step.dir.join(format!("{stem}.json")),
        serde_json::to_vec(&entry)?,
    )?;
    step.preserved.insert(path.to_path_buf());
    Ok(())
}

/// What a sealed step did that only `undo` can take back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub command: String,
    /// The files whose content it replaced while they held some.
    pub overwritten: Vec<PathBuf>,
}

/// End the step in progress. The shell that began it seals the entries every
/// process recorded, keeping the earliest for each file, and the journal drops
/// the steps beyond the ones it keeps. Returns what the sealed step did, when
/// this shell began it and it wrote anything.
pub fn finish_step() -> io::Result<Option<Sealed>> {
    let Some(step) = STEP.lock().take() else {
        return Ok(None);
    };
    let Some(command) = step.command else {
        return Ok(None);
    };
    let mut names = match std::fs::read_dir(&step.dir) {
        Ok(read) => read
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    names.retain(|name| name.extension().is_some_and(|ext| ext == "json"));
    names.sort();
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for name in names {
        let entry: Entry = serde_json::from_slice(&std::fs::read(&name)?)?;
        std::fs::remove_file(&name)?;
        if seen.insert(entry.path.clone()) {
            entries.push(entry);
        } else if let Some(data) = &entry.data {
            std::fs::remove_file(step.dir.join(data))?;
        }
    }
    for entry in &mut entries {
        entry.after = Some(State::of(&entry.path));
    }
    let overwritten = entries
        .iter()
        .filter(|entry| {
            entry.data.as_ref().is_some_and(|data| {
                std::fs::metadata(step.dir.join(data)).is_ok_and(|copy| copy.len() > 0)
            })
        })
        .map(|entry| entry.path.clone())
        .collect();
    let sealed = Sealed {
        command: command.clone(),
        overwritten,
    };
    std::fs::write(
        step.dir.join(RECORD),
        serde_json::to_vec(&Record { command, entries })?,
    )?;
    if let Some(parent) = step.dir.parent() {
        prune(parent)?;
    }
    Ok(Some(sealed))
}

/// The step directories, newest first.
fn steps(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut dirs = std::fs::read_dir(root)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    dirs.sort_by(|a, b| b.cmp(a));
    Ok(dirs)
}

/// Remove every step older than the newest [`KEPT_STEPS`] sealed ones,
/// unsealed leftovers of a shell that stopped mid-command included.
fn prune(root: &Path) -> io::Result<()> {
    let mut sealed = 0;
    for dir in steps(root)? {
        if sealed >= KEPT_STEPS {
            std::fs::remove_dir_all(&dir)?;
        } else if dir.join(RECORD).is_file() {
            sealed += 1;
        }
    }
    Ok(())
}

/// The sealed step directories, newest first.
fn sealed_steps() -> io::Result<Vec<PathBuf>> {
    let Some(root) = root() else {
        return Ok(Vec::new());
    };
    let dirs = match steps(&root) {
        Ok(dirs) => dirs,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    Ok(dirs
        .into_iter()
        .filter(|dir| dir.join(RECORD).is_file())
        .collect())
}

fn restore_modified(
    file: &std::fs::File,
    modified: Option<std::time::SystemTime>,
) -> io::Result<()> {
    modified.map_or(Ok(()), |time| file.set_modified(time))
}

/// The files of `record` that something changed after the step was sealed.
fn changed_since(record: &Record) -> Vec<PathBuf> {
    record
        .entries
        .iter()
        .filter(|entry| {
            let now = State::of(&entry.path);
            entry.after.as_ref() != Some(&now)
                || matches!((&entry.before, now), (Before::Length(_), State::Absent))
        })
        .map(|entry| entry.path.clone())
        .collect()
}

/// What putting back an entry does to its file.
fn restoration(before: &Before) -> Restoration {
    match before {
        Before::Absent => Restoration::Removed,
        Before::Length(_) => Restoration::Truncated,
        Before::Content => Restoration::Restored,
    }
}

/// A step `undo` can reach, and what reverting it would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub command: String,
    pub files: Vec<(PathBuf, Restoration)>,
    /// The files something other than a newer step changed since the step
    /// ran, which stop `undo` from reverting it. A file a newer step wrote
    /// is put back by undoing that step first.
    pub changed: Vec<PathBuf>,
}

/// Every step the journal keeps, newest first, without changing any of them.
/// `undo` reverts the first; only once it is gone is the next reachable.
pub fn pending() -> Result<Vec<Pending>, UndoError> {
    let mut pending = Vec::new();
    let mut written_since = HashSet::new();
    for dir in sealed_steps()? {
        let record: Record = serde_json::from_slice(&std::fs::read(dir.join(RECORD))?)?;
        let changed = changed_since(&record)
            .into_iter()
            .filter(|path| !written_since.contains(path))
            .collect();
        written_since.extend(record.entries.iter().map(|entry| entry.path.clone()));
        pending.push(Pending {
            changed,
            files: record
                .entries
                .iter()
                .map(|entry| (entry.path.clone(), restoration(&entry.before)))
                .collect(),
            command: record.command,
        });
    }
    Ok(pending)
}

/// Revert the most recent sealed step and drop it from the journal, so the
/// next `undo` reaches the one before. Nothing is touched unless every file it
/// wrote is still as the step left it.
pub fn undo() -> Result<Undone, UndoError> {
    let dir = sealed_steps()?
        .into_iter()
        .next()
        .ok_or(UndoError::Nothing)?;
    let record: Record = serde_json::from_slice(&std::fs::read(dir.join(RECORD))?)?;
    let changed = changed_since(&record);
    if !changed.is_empty() {
        return Err(UndoError::Changed {
            command: record.command,
            paths: changed,
        });
    }
    let mut files = Vec::with_capacity(record.entries.len());
    for entry in record.entries.iter().rev() {
        match (&entry.before, &entry.data) {
            (Before::Absent, _) => match std::fs::remove_file(&entry.path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            },
            (Before::Length(len), _) => {
                let file = std::fs::OpenOptions::new().write(true).open(&entry.path)?;
                file.set_len(*len)?;
                restore_modified(&file, entry.modified)?;
            }
            (Before::Content, data) => {
                let data = data.as_deref().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "journal entry without its copy")
                })?;
                std::fs::copy(dir.join(data), &entry.path)?;
                let file = std::fs::OpenOptions::new().write(true).open(&entry.path)?;
                restore_modified(&file, entry.modified)?;
            }
        }
        files.push((entry.path.clone(), restoration(&entry.before)));
    }
    files.reverse();
    std::fs::remove_dir_all(&dir)?;
    Ok(Undone {
        command: record.command,
        files,
    })
}
