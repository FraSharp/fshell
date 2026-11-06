// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::RwLock;
use fshell_core::lock::Mutex;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::ReactiveEvent;

/// Reactive cells, dependency tracking, and file/cell tracking.
pub struct Reactivity {
    #[allow(clippy::type_complexity)]
    pub cells: Arc<
        RwLock<fshell_hash::FxHashMap<String, tokio::sync::watch::Receiver<Arc<Vec<crate::Val>>>>>,
    >,
    pub tx: Arc<tokio::sync::mpsc::Sender<ReactiveEvent>>,
    /// The scheduler's receiver until the first cell starts it.
    pub(crate) pending_scheduler: Arc<Mutex<Option<tokio::sync::mpsc::Receiver<ReactiveEvent>>>>,
    pub pipelines: Arc<RwLock<fshell_hash::FxHashMap<String, String>>>,
    pub deps: Arc<RwLock<fshell_hash::FxHashMap<String, fshell_hash::FxHashSet<String>>>>,
    pub tracked_reads: Arc<RwLock<Option<HashSet<PathBuf>>>>,
    pub tracked_cells: Arc<RwLock<Option<HashSet<String>>>>,
    /// Fast check: set before reactive evaluation starts, cleared after.
    /// Lets track_read/track_cell skip expensive lock acquisitions in the common case.
    pub tracking_active: Arc<AtomicBool>,
    /// Fast check: set to true if any reactive cells are registered to avoid cells lock overhead.
    pub has_cells: Arc<AtomicBool>,
}

impl Reactivity {
    pub(crate) fn new() -> Self {
        let (tx, rx) = tokio::sync::mpsc::channel(1000);
        Self {
            cells: Arc::default(),
            tx: Arc::new(tx),
            pending_scheduler: Arc::new(Mutex::new(Some(rx))),
            pipelines: Arc::default(),
            deps: Arc::default(),
            tracked_reads: Arc::default(),
            tracked_cells: Arc::default(),
            tracking_active: Arc::default(),
            has_cells: Arc::default(),
        }
    }
}

impl Clone for Reactivity {
    fn clone(&self) -> Self {
        Self {
            cells: self.cells.clone(),
            tx: self.tx.clone(),
            pending_scheduler: self.pending_scheduler.clone(),
            pipelines: self.pipelines.clone(),
            deps: self.deps.clone(),
            tracked_reads: self.tracked_reads.clone(),
            tracked_cells: self.tracked_cells.clone(),
            tracking_active: self.tracking_active.clone(),
            has_cells: self.has_cells.clone(),
        }
    }
}

impl std::fmt::Debug for Reactivity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reactivity")
            .field("cells", &self.cells)
            .field("pipelines", &self.pipelines)
            .field("deps", &self.deps)
            .field("tracked_reads", &self.tracked_reads)
            .field("tracked_cells", &self.tracked_cells)
            .field("tracking_active", &self.tracking_active)
            .field("has_cells", &self.has_cells)
            .finish()
    }
}

/// The paths one cell's latest evaluation read.
pub(crate) type WatchRequest = (String, HashSet<PathBuf>);

/// Keep each cell's file watches matching the paths its latest evaluation
/// read, and trigger the cell when one changes. Registering a watch blocks
/// (FSEvents can take seconds), so it happens on this thread rather than on
/// the scheduler's.
pub(crate) fn spawn_file_watcher(
    trigger: Arc<tokio::sync::mpsc::Sender<ReactiveEvent>>,
) -> std::sync::mpsc::Sender<WatchRequest> {
    use notify::Watcher;

    let (requests, incoming) = std::sync::mpsc::channel::<WatchRequest>();
    // Without the thread, cells still evaluate; they only miss file changes.
    let _ = std::thread::Builder::new()
        .name("fsh-cell-watch".into())
        .spawn(move || {
            let mut watchers: fshell_hash::FxHashMap<String, notify::RecommendedWatcher> =
                Default::default();
            let mut watched: fshell_hash::FxHashMap<String, HashSet<PathBuf>> = Default::default();
            for (name, paths) in incoming {
                if !watchers.contains_key(&name) {
                    let trigger = trigger.clone();
                    let cell = name.clone();
                    let Ok(watcher) = notify::RecommendedWatcher::new(
                        move |event: Result<notify::Event, notify::Error>| {
                            if event.is_ok() {
                                let _ =
                                    trigger.blocking_send(ReactiveEvent::TriggerCell(cell.clone()));
                            }
                        },
                        notify::Config::default(),
                    ) else {
                        continue;
                    };
                    watchers.insert(name.clone(), watcher);
                }
                let Some(watcher) = watchers.get_mut(&name) else {
                    continue;
                };
                let old = watched.entry(name).or_default();
                for path in old.difference(&paths) {
                    let _ = watcher.unwatch(path);
                }
                for path in paths.difference(old) {
                    let _ = watcher.watch(path, notify::RecursiveMode::NonRecursive);
                }
                *old = paths;
            }
        });
    requests
}
