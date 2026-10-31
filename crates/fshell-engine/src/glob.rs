// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::Env;
use crate::word::ExpandedWord;
use fshell_core::Val;
use std::time::Instant;

/// Expand command arguments, honouring each word's source quoting where known.
///
/// `words` runs parallel to `args`: a `None` entry means the argument has no
/// source word (a bare variable's value, say) and is passed as it is. A word
/// whose pattern characters are all quoted or escaped is data, not a pattern,
/// so it reaches argv untouched however pattern-like it looks — that is what
/// makes `'*.rs'` one literal argument instead of a file list.
pub fn expand_args_with_words(
    args: Vec<Val>,
    words: &[Option<ExpandedWord>],
    env: &Env,
) -> Result<Vec<Val>, String> {
    let (nullglob, nocaseglob) = {
        let opts = env.options.read();
        (opts.nullglob, opts.nocaseglob)
    };

    let mut authorize = |path: &std::path::Path| {
        if env.pipeline_cancelled() {
            return Err("glob expansion cancelled".to_string());
        }
        env.enforce_capability("glob", crate::CapAction::ReadDir(env.resolve_path(path)))
            .map_err(|e| e.to_string())
    };
    let mut expand = |pattern: &str, nullglob: bool| {
        let relative = !std::path::Path::new(pattern).is_absolute();
        fshell_core::glob_utils::expand_glob_checked_at(
            pattern,
            nullglob,
            nocaseglob,
            &env.cwd(),
            &mut authorize,
        )
        .map(|matches| {
            matches
                .into_iter()
                .map(|path| {
                    let trailing_separator = path.ends_with('/');
                    let rendered = if relative {
                        std::path::Path::new(&path)
                            .strip_prefix(env.cwd())
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or(path)
                    } else {
                        path
                    };
                    // `Path::strip_prefix` drops a trailing separator; the
                    // pattern's `d*/` must keep producing `d1/ d2/`.
                    if trailing_separator && !rendered.ends_with('/') {
                        format!("{rendered}/")
                    } else {
                        rendered
                    }
                })
                .collect::<Vec<_>>()
        })
    };
    let mut expanded_args = Vec::new();
    for (index, arg) in args.into_iter().enumerate() {
        // Only source text is pattern syntax: an argument that is a value
        // (`$x`, `$(cmd)`) or a word with no active pattern reaches argv as is.
        let Some(word) = words
            .get(index)
            .and_then(Option::as_ref)
            .filter(|word| word.needs_expansion())
        else {
            expanded_args.push(arg);
            continue;
        };
        let home = env.home_dir().to_string_lossy().into_owned();
        // Braces, then tilde, then pathnames, as a shell orders them. A word
        // whose pattern matches nothing, or has no wildcard, is its own text.
        for word in word.expand_braces() {
            let word = word.with_tilde(&home);
            let pattern = word.glob_pattern();
            let matches = if fshell_core::glob_utils::has_active_wildcard(&pattern) {
                expand(&pattern, true)?
            } else {
                Vec::new()
            };
            if !matches.is_empty() {
                expanded_args.extend(matches.into_iter().map(Val::String));
            } else if !(nullglob && fshell_core::glob_utils::has_active_wildcard(&pattern)) {
                expanded_args.push(Val::String(word.text()));
            }
        }
    }

    Ok(expanded_args)
}

pub(crate) const SUGGESTION_CACHE_MAX: usize = 256;
/// Entries older than this (in seconds) will be re-computed on next lookup.
pub(crate) const SUGGESTION_CACHE_TTL_SECS: u64 = 5;

struct CacheEntry {
    value: Option<String>,
    timestamp: Instant,
}

pub(crate) struct SuggestionCache {
    entries: std::collections::HashMap<String, CacheEntry>,
    access_order: Vec<String>,
}

impl SuggestionCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            access_order: Vec::new(),
        }
    }

    pub(crate) fn get(&mut self, key: &str) -> Option<Option<String>> {
        self.entries.get(key).map(|e| e.value.clone())
    }

    /// Returns true if the entry exists and is older than TTL.
    pub(crate) fn is_stale(&mut self, key: &str) -> bool {
        self.entries
            .get(key)
            .is_some_and(|e| e.timestamp.elapsed().as_secs() >= SUGGESTION_CACHE_TTL_SECS)
    }

    pub(crate) fn insert(&mut self, key: String, value: Option<String>) {
        let now = Instant::now();
        // If the entry exists and has a different value (e.g. command was just installed),
        // update in-place without changing eviction order.
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.value = value;
            entry.timestamp = now;
            return;
        }
        if self.entries.len() >= SUGGESTION_CACHE_MAX {
            if let Some(oldest) = self.access_order.first().cloned() {
                self.entries.remove(&oldest);
            }
            self.access_order.remove(0);
        }
        self.entries.insert(
            key.clone(),
            CacheEntry {
                value,
                timestamp: now,
            },
        );
        self.access_order.push(key);
    }
}
