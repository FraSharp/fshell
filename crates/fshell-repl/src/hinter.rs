// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Fish-like autosuggestion engine.
//!
//! Searches lightweight local sources in priority order:
//! 1. **History** — finds the most recent command line that starts with the current input.
//! 2. **Path** — uses a background-refreshed directory snapshot for file-path hints.
//!
//! Dynamic command providers are reserved for explicit completion sessions so they do not
//! execute on every prompt redraw.

use fshell_engine::Env;
use nu_ansi_term::{Color, Style};
use std::sync::{Arc, Mutex};

pub struct FshellHinter {
    style: Style,
    min_chars: usize,
    current_hint: String,
    path_cache: Arc<Mutex<Option<DirCache>>>,
    path_updating: Arc<std::sync::atomic::AtomicBool>,
    env: Option<Env>,
}

type DirCache = (String, std::time::Instant, Arc<Vec<(String, bool)>>);

impl Default for FshellHinter {
    fn default() -> Self {
        Self {
            style: Style::default().fg(Color::DarkGray),
            min_chars: 1,
            current_hint: String::new(),
            path_cache: Arc::new(Mutex::new(None)),
            path_updating: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            env: None,
        }
    }
}

impl FshellHinter {
    pub fn with_env(mut self, env: Env) -> Self {
        self.env = Some(env);
        self
    }

    pub fn with_style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    pub fn with_min_chars(mut self, min_chars: usize) -> Self {
        self.min_chars = min_chars;
        self
    }

    const PATH_CACHE_TTL_MS: u64 = 400;

    /// Try to find a history-based hint.
    pub fn history_hint(&self, line: &str) -> Option<String> {
        if line.len() < self.min_chars {
            return None;
        }
        crate::history::query_history_hint(line)
    }

    /// Try to find a path-based hint when the current token looks like a file path.
    pub fn path_hint(&mut self, line: &str) -> Option<String> {
        if line.is_empty() || line.ends_with(char::is_whitespace) {
            return None;
        }
        let last_token = line
            .split(|c: char| c.is_whitespace() || c == '|' || c == '<' || c == '>')
            .next_back()
            .unwrap_or("");

        let looks_like_path = last_token.starts_with('/')
            || last_token.starts_with("./")
            || last_token.starts_with("../")
            || last_token.starts_with("~/")
            || (last_token.contains('/') && !last_token.starts_with('-'));

        if !looks_like_path {
            return None;
        }

        let unquoted = match last_token.strip_prefix(['\'', '"']) {
            // A closed quote ends the word; there is nothing left to extend.
            Some(rest) if rest.contains(['\'', '"']) => return None,
            Some(rest) => rest,
            None => last_token,
        };
        let expanded = if let Some(stripped) = unquoted.strip_prefix("~/") {
            if let Ok(home) = std::env::var("HOME") {
                format!("{}/{}", home, stripped)
            } else {
                unquoted.to_string()
            }
        } else {
            unquoted.to_string()
        };

        let path = std::path::Path::new(&expanded);
        let (dir_to_read, file_prefix, prefix) = if expanded.ends_with('/') {
            (path.to_path_buf(), String::new(), unquoted.to_string())
        } else {
            let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
            let prefix_dir = match unquoted.rfind('/') {
                Some(idx) => &unquoted[..=idx],
                None => "",
            };
            let file_prefix = path
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
            (parent.to_path_buf(), file_prefix, prefix_dir.to_string())
        };

        let dir_str = dir_to_read.to_string_lossy().to_string();
        let mut cached_entries = None;
        let mut needs_refresh = false;

        if let Ok(cache) = self.path_cache.lock() {
            if let Some((cached_dir, timestamp, entries)) = cache.as_ref() {
                if cached_dir == &dir_str
                    && timestamp.elapsed().as_millis() < Self::PATH_CACHE_TTL_MS as u128
                {
                    cached_entries = Some(Arc::clone(entries));
                } else {
                    needs_refresh = true;
                }
            } else {
                needs_refresh = true;
            }
        }

        let mut best_hint: Option<String> = None;

        if needs_refresh
            && !self
                .path_updating
                .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            let path_cache_clone = Arc::clone(&self.path_cache);
            let path_updating_clone = Arc::clone(&self.path_updating);
            let dir_to_read_clone = dir_to_read.clone();
            let dir_str_clone = dir_str.clone();

            std::thread::spawn(move || {
                let mut entries = Vec::new();
                if let Ok(read_dir) = std::fs::read_dir(&dir_to_read_clone) {
                    for entry in read_dir.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                        entries.push((name, is_dir));
                    }
                }
                if let Ok(mut cache) = path_cache_clone.lock() {
                    *cache = Some((dir_str_clone, std::time::Instant::now(), Arc::new(entries)));
                }
                path_updating_clone.store(false, std::sync::atomic::Ordering::SeqCst);
            });
        }

        if let Some(cached_entries) = &cached_entries {
            for (name, is_dir) in cached_entries.iter() {
                if name.starts_with(&file_prefix) && name.len() > file_prefix.len() {
                    let mut full = format!("{}{}", prefix, name);
                    if *is_dir {
                        full.push('/');
                    }
                    if let Some(ref current) = best_hint {
                        if full.len() < current.len()
                            || (full.len() == current.len() && full < *current)
                        {
                            best_hint = Some(full);
                        }
                    } else {
                        best_hint = Some(full);
                    }
                }
            }
        }
        best_hint.map(|full| full[prefix.len() + file_prefix.len()..].to_string())
    }

    /// Try to find a completion-based hint.
    pub fn completion_hint(&self, line: &str) -> Option<String> {
        let env = self.env.as_ref()?;
        let pos = line.len();
        let suggestions = crate::autocomplete::get_custom_completions(line, pos, env)?;
        if suggestions.is_empty() {
            return None;
        }
        let first_sugg = &suggestions[0];
        let span = first_sugg.span;

        if span.start <= pos && span.end <= pos && span.start <= span.end {
            let mut completed = line[..span.start].to_string();
            completed.push_str(&first_sugg.value);
            if completed.starts_with(line) && completed.len() > line.len() {
                return Some(completed[line.len()..].to_string());
            }
        }
        None
    }

    pub fn handle(&mut self, line: &str, pos: usize, use_ansi_coloring: bool) -> String {
        if pos != line.len() {
            self.current_hint.clear();
            return String::new();
        }
        let hint = self
            .history_hint(line)
            .or_else(|| self.path_hint(line))
            .unwrap_or_default();
        self.current_hint = hint.clone();
        if hint.is_empty() {
            return String::new();
        }
        if use_ansi_coloring {
            format!("{}{}{}", self.style.prefix(), hint, self.style.suffix())
        } else {
            hint
        }
    }

    pub fn complete_hint(&self) -> String {
        self.current_hint.clone()
    }

    pub fn next_hint_token(&self) -> String {
        self.current_hint
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_path_hint_does_not_crash() {
        let mut h = FshellHinter::default();
        let _hint = h.path_hint("/nonexistent/path/");
    }

    fn hinter_seeing(dir: &str, entries: &[(&str, bool)]) -> FshellHinter {
        let h = FshellHinter::default();
        let entries = entries
            .iter()
            .map(|(name, is_dir)| (name.to_string(), *is_dir));
        *h.path_cache.lock().expect("path cache lock") = Some((
            dir.to_string(),
            std::time::Instant::now(),
            Arc::new(entries.collect()),
        ));
        h
    }

    #[test]
    fn path_hint_extends_a_quoted_non_ascii_name() {
        let mut h = hinter_seeing(".", &[("äöx", false), ("src", true)]);
        assert_eq!(h.path_hint("cat './ä").as_deref(), Some("öx"));
        assert_eq!(h.path_hint("cat ./s").as_deref(), Some("rc/"));
    }

    #[test]
    fn path_hint_stops_at_a_closed_quote_or_trailing_space() {
        let mut h = hinter_seeing(".", &[("src", true)]);
        assert_eq!(h.path_hint("ls './s'"), None);
        assert_eq!(h.path_hint("ls ./s "), None);
    }

    #[test]
    fn test_hinter_complete_hint() {
        let h = FshellHinter {
            current_hint: "uild --release".to_string(),
            ..Default::default()
        };
        assert_eq!(h.complete_hint(), "uild --release");
    }

    #[test]
    fn test_hinter_next_hint_token() {
        let h = FshellHinter {
            current_hint: "build --release".to_string(),
            ..Default::default()
        };
        assert_eq!(h.next_hint_token(), "build");
    }

    #[test]
    fn test_completion_hint() {
        let env = fshell_engine::Env::new();
        {
            let mut reg = env.completions.write();
            let mut comp = fshell_core::CommandCompletion::default();
            comp.flags.push(fshell_core::FlagCompletion {
                parent_subcmds: vec![],
                short: Some("f".to_string()),
                long: Some("force".to_string()),
                desc: Some("Force action".to_string()),
                choices: None,
            });
            reg.insert("mycmd".to_string(), comp);
        }

        let mut h = FshellHinter::default().with_env(env);
        let result = h.handle("mycmd -", 7, false);
        assert!(result.is_empty());
        assert!(!h.completion_hint("mycmd -").unwrap_or_default().is_empty());
    }

    #[test]
    fn test_history_hint_in_memory() {
        crate::history::record_command_in_memory("git checkout main");
        let h = FshellHinter::default();
        let hint = h.history_hint("git ch");
        assert_eq!(hint.as_deref(), Some("eckout main"));
    }
}
