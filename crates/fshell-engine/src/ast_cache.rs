// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Parsed `source` files, so a file sourced repeatedly is parsed once.
//!
//! An entry is valid only for the exact text it was parsed from: the file is
//! read on every `source` anyway, and comparing that text with the stored one
//! is exact and costs less than hashing it. Statements are shared, never
//! copied, between the cache and every evaluation of them.

use fshell_core::Stmt;
use fshell_hash::FxHashMap;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct CacheEntry {
    text: Box<str>,
    stmts: Arc<[Stmt]>,
}

pub struct AstCache {
    entries: FxHashMap<PathBuf, CacheEntry>,
    /// Paths from least to most recently used.
    lru_keys: VecDeque<PathBuf>,
    max_size: usize,
}

impl AstCache {
    pub fn new(max_size: usize) -> Self {
        Self {
            entries: FxHashMap::default(),
            lru_keys: VecDeque::new(),
            max_size,
        }
    }

    /// The statements parsed from `path` when it held exactly `text`.
    pub fn get(&mut self, path: &Path, text: &str) -> Option<Arc<[Stmt]>> {
        let entry = self
            .entries
            .get(path)
            .filter(|entry| *entry.text == *text)?;
        let stmts = Arc::clone(&entry.stmts);
        self.touch(path.to_path_buf());
        Some(stmts)
    }

    pub fn insert(&mut self, path: PathBuf, text: &str, stmts: Arc<[Stmt]>) {
        self.entries.insert(
            path.clone(),
            CacheEntry {
                text: text.into(),
                stmts,
            },
        );
        self.touch(path);
        while self.entries.len() > self.max_size {
            let Some(oldest) = self.lru_keys.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    fn touch(&mut self, path: PathBuf) {
        if let Some(position) = self.lru_keys.iter().position(|key| *key == path) {
            self.lru_keys.remove(position);
        }
        self.lru_keys.push_back(path);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru_keys.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed() -> Arc<[Stmt]> {
        Arc::from(Vec::new())
    }

    #[test]
    fn entries_hit_only_their_exact_text_and_evict_the_least_recent() {
        let mut cache = AstCache::new(2);
        let path = PathBuf::from("test.fsh");

        cache.insert(path.clone(), "echo a", parsed());
        assert!(cache.get(&path, "echo a").is_some());
        assert!(cache.get(&path, "echo b").is_none());

        let p2 = PathBuf::from("test2.fsh");
        let p3 = PathBuf::from("test3.fsh");
        cache.insert(p2.clone(), "two", parsed());
        cache.insert(p3.clone(), "three", parsed());

        assert!(cache.get(&path, "echo a").is_none());
        assert!(cache.get(&p2, "two").is_some());
        assert!(cache.get(&p3, "three").is_some());
    }

    #[test]
    fn the_same_text_on_distinct_paths_has_independent_entries() {
        let mut cache = AstCache::new(2);
        let first = PathBuf::from("first.fsh");
        let second = PathBuf::from("second.fsh");

        cache.insert(first.clone(), "same", parsed());
        cache.insert(second.clone(), "same", parsed());

        assert!(cache.get(&first, "same").is_some());
        assert!(cache.get(&second, "same").is_some());
    }

    #[test]
    fn replacing_a_path_does_not_leave_a_stale_lru_entry() {
        let mut cache = AstCache::new(1);
        let path = PathBuf::from("changed.fsh");

        cache.insert(path.clone(), "one", parsed());
        cache.insert(path.clone(), "two", parsed());
        cache.insert(PathBuf::from("other.fsh"), "three", parsed());

        assert!(cache.get(&path, "two").is_none());
        assert!(cache.get(&PathBuf::from("other.fsh"), "three").is_some());
    }

    #[test]
    fn a_hit_shares_the_parsed_statements() {
        let mut cache = AstCache::new(1);
        let path = PathBuf::from("shared.fsh");
        let stmts = parsed();
        cache.insert(path.clone(), "x", Arc::clone(&stmts));
        let hit = cache.get(&path, "x").expect("hit");
        assert!(Arc::ptr_eq(&hit, &stmts));
    }
}
