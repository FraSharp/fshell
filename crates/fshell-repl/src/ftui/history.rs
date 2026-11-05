// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::history::{HistoryEntry, HistoryQuery, shared_store};
use std::sync::{Arc, Mutex, mpsc};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum HistoryFilterMode {
    Global,
    Host,
    Cwd,
    Session,
}

impl HistoryFilterMode {
    pub fn next(self) -> Self {
        match self {
            HistoryFilterMode::Global => HistoryFilterMode::Host,
            HistoryFilterMode::Host => HistoryFilterMode::Cwd,
            HistoryFilterMode::Cwd => HistoryFilterMode::Session,
            HistoryFilterMode::Session => HistoryFilterMode::Global,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            HistoryFilterMode::Global => "GLOBAL",
            HistoryFilterMode::Host => "HOST",
            HistoryFilterMode::Cwd => "DIRECTORY",
            HistoryFilterMode::Session => "SESSION",
        }
    }
}

/// What the history overlay lists and how.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum HistoryView {
    /// Incremental search over the history database.
    #[default]
    Search,
    /// The same search laid out as a table with its metadata.
    Explorer,
    /// Commands aborted with Ctrl-C this session, newest first.
    Aborted,
}

pub struct HistoryManager {
    pub active: bool,
    view: HistoryView,
    pub query: String,
    pub filter_mode: HistoryFilterMode,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub results: Vec<HistoryEntry>,
    // Alt+R stack: Cache of commands aborted via Ctrl-C
    pub aborted_commands: Vec<String>,
    /// The query `results` will answer once its search finishes.
    generation: u64,
    searching: bool,
    worker: Option<SearchWorker>,
}

/// A history search and the generation of the query it answers.
struct SearchRequest {
    generation: u64,
    query: Option<String>,
    cwd: Option<String>,
    session: Option<String>,
    host: Option<String>,
}

impl SearchRequest {
    fn run(&self) -> Vec<HistoryEntry> {
        // Each command once, most recent first, capped for the picker.
        shared_store()
            .and_then(|store| {
                store
                    .search(&HistoryQuery {
                        limit: Some(100),
                        command: self.query.clone(),
                        cwd: self.cwd.clone(),
                        session: self.session.clone(),
                        host: self.host.clone(),
                        exit_code: None,
                        invocation: None,
                    })
                    .ok()
            })
            .unwrap_or_default()
    }
}

/// The latest finished search: its generation and its results.
type Answer = Arc<Mutex<Option<(u64, Vec<HistoryEntry>)>>>;

/// Runs history searches off the input thread. A burst of keystrokes asks
/// for many searches; only the newest waiting one runs.
struct SearchWorker {
    requests: mpsc::Sender<SearchRequest>,
    answer: Answer,
}

impl SearchWorker {
    fn start() -> std::io::Result<Self> {
        let (requests, incoming) = mpsc::channel::<SearchRequest>();
        let answer: Answer = Arc::new(Mutex::new(None));
        let published = Arc::clone(&answer);
        std::thread::Builder::new()
            .name("history-search".into())
            .spawn(move || {
                while let Ok(mut request) = incoming.recv() {
                    while let Ok(newer) = incoming.try_recv() {
                        request = newer;
                    }
                    let results = request.run();
                    if let Ok(mut slot) = published.lock() {
                        *slot = Some((request.generation, results));
                    }
                }
            })?;
        Ok(Self { requests, answer })
    }
}

impl Default for HistoryManager {
    fn default() -> Self {
        Self {
            active: false,
            view: HistoryView::default(),
            query: String::new(),
            filter_mode: HistoryFilterMode::Global,
            selected_idx: 0,
            scroll_offset: 0,
            results: Vec::new(),
            aborted_commands: Vec::new(),
            generation: 0,
            searching: false,
            worker: None,
        }
    }
}

impl HistoryManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn view(&self) -> HistoryView {
        self.view
    }

    /// Show `view` from a fresh query and the first entry.
    pub fn open(
        &mut self,
        view: HistoryView,
        current_cwd: &str,
        current_host: &str,
        current_session: &str,
    ) {
        self.reset();
        self.active = true;
        self.view = view;
        self.update_results(current_cwd, current_host, current_session);
    }

    pub fn add_aborted(&mut self, cmd: &str) {
        let trimmed = cmd.trim();
        if !trimmed.is_empty() {
            // Remove duplication if it was already on top of stack
            self.aborted_commands.retain(|c| c != trimmed);
            self.aborted_commands.push(trimmed.to_string());
        }
    }

    /// Ask for the results of the current query and filter. They arrive
    /// through [`receive_results`](Self::receive_results); until then the
    /// previous results stay on screen.
    pub fn update_results(&mut self, current_cwd: &str, current_host: &str, current_session: &str) {
        if self.view == HistoryView::Aborted {
            return;
        }
        self.generation += 1;
        let request = SearchRequest {
            generation: self.generation,
            query: Some(self.query.trim().to_string()).filter(|query| !query.is_empty()),
            cwd: (self.filter_mode == HistoryFilterMode::Cwd).then(|| current_cwd.to_string()),
            session: (self.filter_mode == HistoryFilterMode::Session)
                .then(|| current_session.to_string()),
            host: (self.filter_mode == HistoryFilterMode::Host).then(|| current_host.to_string()),
        };
        if self.worker.is_none() {
            self.worker = SearchWorker::start().ok();
        }
        match &self.worker {
            Some(worker) => {
                if let Err(mpsc::SendError(request)) = worker.requests.send(request) {
                    self.worker = None;
                    self.show(request.run());
                    return;
                }
                self.searching = true;
            }
            // No thread to run it on: search here rather than not at all.
            None => self.show(request.run()),
        }
    }

    /// Take the answer to the latest query, if it has arrived. Returns
    /// whether the results changed.
    pub fn receive_results(&mut self) -> bool {
        let answer = self
            .worker
            .as_ref()
            .and_then(|worker| worker.answer.lock().ok()?.take());
        match answer {
            Some((generation, results)) if generation == self.generation => {
                self.show(results);
                true
            }
            _ => false,
        }
    }

    /// Whether a search is still running for the current query.
    pub fn is_searching(&self) -> bool {
        self.searching
    }

    fn show(&mut self, results: Vec<HistoryEntry>) {
        self.searching = false;
        self.results = results;
        if self.results.is_empty() {
            self.selected_idx = 0;
            self.scroll_offset = 0;
        } else if self.selected_idx >= self.results.len() {
            self.selected_idx = self.results.len() - 1;
        }
    }

    /// Returns the count of items in the currently active view.
    /// For aborted commands, this is the count of aborted commands.
    /// For normal history, this is the count of results.
    pub fn active_count(&self) -> usize {
        if self.view == HistoryView::Aborted {
            self.aborted_commands.len()
        } else {
            self.results.len()
        }
    }

    pub fn select_next(&mut self) {
        let len = self.active_count();
        if len == 0 {
            return;
        }
        self.selected_idx = (self.selected_idx + 1) % len;
    }

    pub fn select_prev(&mut self) {
        let len = self.active_count();
        if len == 0 {
            return;
        }
        if self.selected_idx == 0 {
            self.selected_idx = len - 1;
        } else {
            self.selected_idx -= 1;
        }
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.view = HistoryView::default();
        self.query.clear();
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.results.clear();
    }

    pub fn get_selected(&self) -> Option<String> {
        if self.view == HistoryView::Aborted {
            if self.selected_idx < self.aborted_commands.len() {
                // Return in reverse order (newest first)
                let rev_idx = self.aborted_commands.len() - 1 - self.selected_idx;
                return Some(self.aborted_commands[rev_idx].clone());
            }
        } else if self.selected_idx < self.results.len() {
            return Some(self.results[self.selected_idx].command.clone());
        }
        None
    }

    /// Adjust `scroll_offset` to ensure the currently selected item is visible.
    /// `max_h` is the maximum number of visible rows.
    /// `selected_idx` is always a visual index: 0 = first displayed item (newest
    /// for aborted commands, first DB result for normal history).
    /// `scroll_offset` is the index into the displayed list (reversed for aborted).
    /// This ensures the invariant: scroll_offset <= selected_idx < scroll_offset + max_h.
    pub fn adjust_scroll(&mut self, max_h: usize) {
        if max_h == 0 {
            return;
        }
        let total = self.active_count();
        if total == 0 {
            self.scroll_offset = 0;
            return;
        }
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + max_h {
            let new_offset = self.selected_idx + 1 - max_h;
            self.scroll_offset = new_offset.min(total.saturating_sub(max_h));
        }
    }

    pub fn delete_selected(&mut self) {
        if self.view == HistoryView::Aborted || self.selected_idx >= self.results.len() {
            return;
        }
        let id = self.results[self.selected_idx].id;
        if let Some(store) = shared_store() {
            let _ = store.delete(id);
        }
        self.results.remove(self.selected_idx);
        if self.selected_idx > 0 && self.selected_idx >= self.results.len() {
            self.selected_idx = self.results.len().saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for_results(mgr: &mut HistoryManager) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !mgr.receive_results() {
            assert!(std::time::Instant::now() < deadline, "no search answer");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn searches_answer_off_the_input_thread_and_the_latest_query_wins() {
        let _lock = crate::history::TEST_DB_LOCK.blocking_lock();
        let directory = tempfile::tempdir().expect("temporary directory");
        let store =
            fshell_history::init_at(directory.path().join("history.db")).expect("history database");
        for (index, command) in ["cargo build", "git status"].into_iter().enumerate() {
            store
                .record(&fshell_history::NewEntry {
                    command,
                    timestamp_ms: index as i64,
                    invocation: fshell_history::Invocation::Interactive,
                    origin: &fshell_history::Origin {
                        cwd: "/w".to_string(),
                        session_id: "s".to_string(),
                        hostname: "h".to_string(),
                        username: "u".to_string(),
                    },
                })
                .expect("logged")
                .finish(0);
        }

        let mut mgr = HistoryManager::new();
        mgr.query = "cargo".into();
        mgr.update_results("/w", "h", "s");
        assert!(mgr.is_searching());
        wait_for_results(&mut mgr);
        assert!(!mgr.is_searching());
        assert_eq!(mgr.results.len(), 1);

        mgr.query = "zzz".into();
        mgr.update_results("/w", "h", "s");
        mgr.query = "git".into();
        mgr.update_results("/w", "h", "s");
        wait_for_results(&mut mgr);
        assert_eq!(mgr.results[0].command, "git status");

        fshell_history::reset_shared();
    }

    #[test]
    fn opening_a_view_starts_from_a_fresh_query() {
        let _lock = crate::history::TEST_DB_LOCK.blocking_lock();
        let directory = tempfile::tempdir().expect("temporary directory");
        fshell_history::init_at(directory.path().join("history.db")).expect("history database");
        let mut mgr = HistoryManager::new();
        mgr.add_aborted("make deploy");
        mgr.open(HistoryView::Aborted, "/w", "h", "s");
        mgr.query = "deploy".into();
        mgr.selected_idx = 3;
        mgr.scroll_offset = 2;
        assert_eq!(mgr.get_selected(), None);

        mgr.open(HistoryView::Explorer, "/w", "h", "s");
        assert_eq!(mgr.view(), HistoryView::Explorer);
        assert!(mgr.query.is_empty());
        assert_eq!((mgr.selected_idx, mgr.scroll_offset), (0, 0));

        mgr.reset();
        assert_eq!(mgr.view(), HistoryView::Search);
        fshell_history::reset_shared();
    }
}
