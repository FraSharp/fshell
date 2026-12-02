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
//!
//! A step is sealed by renaming its directory away: an entry published after
//! the rename cannot enter the sealed step, so the child that publishes it
//! starts a step of its own and seals that when it exits.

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
    root: PathBuf,
    dir: PathBuf,
    /// The command line, for the shell that seals the step; a child shell that
    /// joined its parent has none and leaves the sealing to the parent.
    command: Option<String>,
    /// The label a child that joins this step uses if it has to start a late
    /// step because this one was already sealed.
    label: Option<String>,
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
    crate::resolve_config_dir().map(|dir| dir.join("undo"))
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

fn begin_step_in(root: PathBuf, command: &str) {
    let dir = root.join(unique(now_nanos()));
    *STEP.lock() = Some(Step {
        root,
        dir,
        command: Some(command.to_string()),
        label: None,
        preserved: HashSet::new(),
    });
}

/// Begin the step for `command`: the redirections it performs are journaled
/// until [`finish_step`]. The step directory is created by the first entry or
/// when the step is handed to a child shell.
pub fn begin_step(command: &str) {
    if let Some(root) = root() {
        begin_step_in(root, command);
    } else {
        *STEP.lock() = None;
    }
}

fn current_step_in(env: Option<&crate::Env>) -> Option<PathBuf> {
    let mut guard = STEP.lock();
    let step = guard.as_mut()?;
    // Only the shell that owns the step creates its directory. A child
    // handing it on leaves a sealed directory missing, which is how its own
    // child recognises that it must open a late step.
    if step.command.is_some()
        && let Err(error) = std::fs::create_dir_all(&step.dir)
    {
        if let Some(env) = env {
            env.report_diagnostic(&fshell_core::diagnostic::Diagnostic::from_io(
                "undo journal",
                &error,
            ));
        }
        return None;
    }
    Some(step.dir.clone())
}

/// The directory of the step in progress, for a child shell to [`join_step`].
///
/// Creating it here means a child that finds it missing knows the parent has
/// sealed it.
pub fn current_step() -> Option<PathBuf> {
    current_step_in(None)
}

/// [`current_step`] for a handoff, reporting a directory that cannot be made.
pub(crate) fn current_step_or_report(env: &crate::Env) -> Option<PathBuf> {
    current_step_in(Some(env))
}

/// The command line of the step in progress, for a child shell to label a late
/// step with.
pub fn current_command() -> Option<String> {
    STEP.lock()
        .as_ref()
        .and_then(|step| step.command.clone().or_else(|| step.label.clone()))
}

/// Whether this process began the current step and must seal it when it exits.
/// A child that only joined its parent's step does not own it.
pub fn owns_step() -> bool {
    STEP.lock()
        .as_ref()
        .is_some_and(|step| step.command.is_some())
}

/// Journal this process's redirections into the parent's step at `dir`.
pub fn join_step(dir: PathBuf) {
    join_step_labelled(dir, None);
}

fn join_step_labelled_in(root: PathBuf, dir: PathBuf, label: Option<String>) {
    *STEP.lock() = Some(Step {
        root,
        dir,
        command: None,
        label,
        preserved: HashSet::new(),
    });
}

/// Journal into the parent's step, labelling a late step with `label`.
pub fn join_step_labelled(dir: PathBuf, label: Option<String>) {
    if let Some(root) = root() {
        join_step_labelled_in(root, dir, label);
    } else {
        *STEP.lock() = None;
    }
}

/// Write the bytes to the temporary name the reader ignores.
fn stage(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    Ok(tmp)
}

/// Make a staged file visible under its final name, atomically.
fn commit(tmp: &Path, path: &Path) -> io::Result<()> {
    std::fs::rename(tmp, path)
}

/// Publish a journal file atomically: the reader only accepts its final name,
/// and the rename makes either all of it or none of it visible.
fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = stage(path, bytes)?;
    match commit(&tmp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&tmp);
            Err(error)
        }
    }
}

/// Move a child whose parent sealed before it journaled into a step of its own.
/// That child seals the new step when it exits, so its redirection is still
/// undone rather than left behind in a sealed step.
fn become_late(step: &mut Step) -> io::Result<()> {
    let dir = step.root.join(unique(now_nanos()));
    std::fs::create_dir_all(&dir)?;
    let label = step
        .label
        .take()
        .unwrap_or_else(|| "(background)".to_string());
    step.dir = dir;
    step.command = Some(label);
    step.preserved.clear();
    Ok(())
}

fn write_entry(step: &Step, path: &Path, stem: &str, entry: &Entry) -> io::Result<()> {
    // A joining child never creates the parent's directory: if it vanished,
    // the parent sealed the step, and the failure sends the entry to a late
    // step instead of silently recreating the sealed one.
    if step.command.is_some() {
        std::fs::create_dir_all(&step.dir)?;
    }
    if let Some(data) = &entry.data {
        std::fs::copy(path, step.dir.join(data))?;
    }
    publish(
        &step.dir.join(format!("{stem}.json")),
        &serde_json::to_vec(entry)?,
    )
}

/// Record what `path` holds before a redirection does `write` to it. Outside
/// a step, and for anything but a regular file or a missing one, it does
/// nothing.
pub fn preserve(path: &Path, write: Write) -> io::Result<()> {
    let mut guard = STEP.lock();
    let Some(step) = guard.as_mut() else {
        return Ok(());
    };
    preserve_in(step, path, write)
}

fn preserve_in(step: &mut Step, path: &Path, write: Write) -> io::Result<()> {
    // The preserved set belongs to the current step directory: after a seal,
    // start the late step and clear it before deciding whether to skip.
    if step.command.is_none() && !step.dir.exists() {
        become_late(step)?;
    }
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
    let stem = unique(now_nanos());
    let data = matches!(before, Before::Content).then(|| format!("{stem}.data"));
    let entry = Entry {
        path: path.to_path_buf(),
        before,
        data,
        modified,
        after: None,
    };
    loop {
        if step.command.is_none() && !step.dir.exists() {
            become_late(step)?;
        }
        match write_entry(step, path, &stem, &entry) {
            Ok(()) => break,
            Err(error)
                if step.command.is_none()
                    && error.kind() == io::ErrorKind::NotFound
                    && !step.dir.exists()
                    && path.exists() =>
            {
                become_late(step)?;
            }
            Err(error) => return Err(error),
        }
    }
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
    seal_step(step.dir, command)
}

/// The name a step is moved to while it is sealed. Readers accept any
/// directory carrying a record, and a child publishing to the old name fails
/// instead of adding to a step the parent has already read.
fn sealed_dir(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_os_string();
    name.push(".sealed");
    PathBuf::from(name)
}

fn remove_empty_root(dir: &Path) {
    if let Some(parent) = dir.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}

fn seal_step(dir: PathBuf, command: String) -> io::Result<Option<Sealed>> {
    let sealed_dir = sealed_dir(&dir);
    match std::fs::rename(&dir, &sealed_dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            remove_empty_root(&dir);
            return Ok(None);
        }
        Err(error) => return Err(error),
    }
    match seal_entries(&sealed_dir, command) {
        Ok(Some(sealed)) => {
            if let Some(parent) = sealed_dir.parent() {
                prune(parent)?;
            }
            Ok(Some(sealed))
        }
        Ok(None) => {
            let _ = std::fs::remove_dir_all(&sealed_dir);
            remove_empty_root(&sealed_dir);
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn seal_entries(dir: &Path, command: String) -> io::Result<Option<Sealed>> {
    let mut names = std::fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    // A publication interrupted by the rename into sealed leaves its staging
    // file here; the entry it belonged to went to a late step instead.
    for name in &names {
        if name.extension().is_some_and(|ext| ext == "tmp") {
            std::fs::remove_file(name)?;
        }
    }
    names.retain(|name| name.extension().is_some_and(|ext| ext == "json"));
    names.sort();
    if names.is_empty() {
        return Ok(None);
    }
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for name in names {
        let entry: Entry = serde_json::from_slice(&std::fs::read(&name)?)?;
        std::fs::remove_file(&name)?;
        if seen.insert(entry.path.clone()) {
            entries.push(entry);
        } else if let Some(data) = &entry.data {
            std::fs::remove_file(dir.join(data))?;
        }
    }
    for entry in &mut entries {
        entry.after = Some(State::of(&entry.path));
    }
    let overwritten = entries
        .iter()
        .filter(|entry| {
            entry.data.as_ref().is_some_and(|data| {
                std::fs::metadata(dir.join(data)).is_ok_and(|copy| copy.len() > 0)
            })
        })
        .map(|entry| entry.path.clone())
        .collect();
    let sealed = Sealed {
        command: command.clone(),
        overwritten,
    };
    publish(
        &dir.join(RECORD),
        &serde_json::to_vec(&Record { command, entries })?,
    )?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_file(step: &Path) -> io::Result<PathBuf> {
        let target = step.with_file_name("target.txt");
        let entry = Entry {
            path: target,
            before: Before::Absent,
            data: None,
            modified: None,
            after: None,
        };
        let path = step.join("entry.json");
        stage(&path, &serde_json::to_vec(&entry)?)?;
        Ok(path)
    }

    fn entries_with_extension(dir: &Path, extension: &str) -> io::Result<usize> {
        Ok(std::fs::read_dir(dir)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .filter(|path| path.extension().is_some_and(|ext| ext == extension))
            .count())
    }

    #[test]
    fn an_entry_is_invisible_until_its_staging_file_is_committed() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let step = temp.path().join("step");
        std::fs::create_dir(&step)?;
        let path = entry_file(&step)?;
        let tmp = path.with_extension("tmp");
        assert!(!path.exists(), "the staged entry is not visible yet");
        assert!(tmp.exists());

        // A seal between staging and committing sees no entry; the commit then
        // cannot add one to the sealed step.
        assert!(seal_step(step.clone(), "echo > target.txt".to_string())?.is_none());
        assert!(!step.exists());
        assert_eq!(
            commit(&tmp, &path)
                .expect_err("the sealed step is gone")
                .kind(),
            io::ErrorKind::NotFound
        );
        Ok(())
    }

    #[test]
    fn sealing_a_step_removes_staged_temporaries_and_keeps_complete_entries() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let step = temp.path().join("step");
        std::fs::create_dir(&step)?;
        let target = temp.path().join("target.txt");
        let entry = Entry {
            path: target.clone(),
            before: Before::Absent,
            data: None,
            modified: None,
            after: None,
        };
        std::fs::write(step.join("entry.json"), serde_json::to_vec(&entry)?)?;
        std::fs::write(step.join("entry.tmp"), b"not an entry yet")?;

        assert!(seal_step(step.clone(), "echo > target.txt".to_string())?.is_some());
        let sealed = sealed_dir(&step);
        assert!(!sealed.join("entry.tmp").exists());
        let record: Record = serde_json::from_slice(&std::fs::read(sealed.join(RECORD))?)?;
        assert_eq!(record.entries.len(), 1);
        assert_eq!(record.entries[0].path, target);
        Ok(())
    }

    #[test]
    fn a_repeat_write_into_a_live_joined_step_is_deduplicated() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let step_dir = temp.path().join("step");
        std::fs::create_dir(&step_dir)?;
        let target = temp.path().join("target.txt");
        std::fs::write(&target, b"before\n")?;
        let mut step = Step {
            root: temp.path().to_path_buf(),
            dir: step_dir.clone(),
            command: None,
            label: Some("echo after > target.txt".to_string()),
            preserved: HashSet::new(),
        };

        preserve_in(&mut step, &target, Write::Overwrite)?;
        preserve_in(&mut step, &target, Write::Overwrite)?;
        assert_eq!(entries_with_extension(&step_dir, "json")?, 1);
        assert_eq!(entries_with_extension(&step_dir, "data")?, 1);
        Ok(())
    }

    #[test]
    fn a_repeat_write_after_the_seal_opens_a_late_step() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let parent = temp.path().join("step");
        std::fs::create_dir(&parent)?;
        let target = temp.path().join("target.txt");
        std::fs::write(&target, b"before\n")?;
        let mut step = Step {
            root: temp.path().to_path_buf(),
            dir: parent.clone(),
            command: None,
            label: Some("echo after > target.txt".to_string()),
            preserved: HashSet::new(),
        };

        preserve_in(&mut step, &target, Write::Overwrite)?;
        assert!(seal_step(parent.clone(), "echo after > target.txt".to_string())?.is_some());
        preserve_in(&mut step, &target, Write::Overwrite)?;

        assert_ne!(step.dir, parent);
        assert_eq!(step.command.as_deref(), Some("echo after > target.txt"));
        assert_eq!(entries_with_extension(&step.dir, "json")?, 1);
        Ok(())
    }

    struct TestRoot {
        _serial: std::sync::MutexGuard<'static, ()>,
        undo: PathBuf,
    }

    impl TestRoot {
        fn new(temp: &tempfile::TempDir) -> Self {
            static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let serial = SERIAL
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Self {
                _serial: serial,
                undo: temp.path().join("undo"),
            }
        }
    }

    #[test]
    fn a_step_with_no_entries_leaves_nothing_on_disk() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = TestRoot::new(&temp);

        begin_step_in(root.undo.clone(), "true");
        assert!(!root.undo.exists(), "begin_step must not touch the disk");
        assert!(finish_step()?.is_none());
        assert!(!root.undo.exists(), "an empty step leaves no trace");
        Ok(())
    }

    #[test]
    fn a_handed_off_step_exists_before_the_child_runs() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = TestRoot::new(&temp);

        begin_step_in(root.undo.clone(), "echo > target.txt");
        assert!(!root.undo.exists(), "begin_step must not touch the disk");
        let step = current_step().expect("a step is handed to the child");
        assert!(step.is_dir());
        assert_eq!(step.parent(), Some(root.undo.as_path()));
        assert!(finish_step()?.is_none());
        assert!(!root.undo.exists(), "the empty handoff leaves no trace");
        Ok(())
    }

    #[test]
    fn a_child_that_finds_its_step_missing_opens_a_late_step() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = TestRoot::new(&temp);
        let target = temp.path().join("target.txt");
        std::fs::write(&target, b"before\n")?;

        begin_step_in(root.undo.clone(), "echo inner > target.txt");
        let parent = current_step().expect("a step is handed to the child");
        assert!(finish_step()?.is_none());
        assert!(!parent.exists(), "the empty parent step is gone");

        join_step_labelled_in(
            root.undo.clone(),
            parent.clone(),
            Some("echo inner > target.txt".to_string()),
        );
        preserve(&target, Write::Overwrite)?;
        let late = current_step().expect("the child opened a late step");
        assert_ne!(late, parent);
        assert_eq!(entries_with_extension(&late, "json")?, 1);
        assert!(finish_step()?.is_some(), "the late step seals itself");
        assert!(sealed_dir(&late).join(RECORD).is_file());
        Ok(())
    }
}
