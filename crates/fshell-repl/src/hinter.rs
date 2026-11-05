// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Fish-like autosuggestion engine.
//!
//! Searches lightweight local sources in priority order:
//! 1. **History** — finds the most recent command line that starts with the current input.
//! 2. **Path** — extends a file path from the completion engine's directory
//!    snapshots, read in the background so a redraw never waits on the disk.
//!
//! Dynamic command providers are reserved for explicit completion sessions so they do not
//! execute on every prompt redraw.

use fshell_engine::Env;
use nu_ansi_term::{Color, Style};

pub struct FshellHinter {
    style: Style,
    min_chars: usize,
    current_hint: String,
    env: Option<Env>,
}

impl Default for FshellHinter {
    fn default() -> Self {
        Self {
            style: Style::default().fg(Color::DarkGray),
            min_chars: 1,
            current_hint: String::new(),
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

    /// Try to find a history-based hint.
    pub fn history_hint(&self, line: &str) -> Option<String> {
        if line.len() < self.min_chars {
            return None;
        }
        crate::history::query_history_hint(line)
    }

    /// Try to find a path-based hint when the current token looks like a file path.
    pub fn path_hint(&mut self, line: &str) -> Option<String> {
        let token = crate::ftui::completions::extract_quote_aware_token(line);
        let path_text = token.trim_start_matches(['\'', '"']);
        let looks_like_path = path_text.starts_with('/')
            || path_text.starts_with("./")
            || path_text.starts_with("../")
            || path_text.starts_with("~/")
            || (path_text.contains('/') && !path_text.starts_with('-'));
        if token.is_empty() || !looks_like_path {
            return None;
        }
        let cwd = match &self.env {
            Some(env) => env.cwd(),
            None => std::env::current_dir().ok()?,
        };
        crate::autocomplete::files::path_hint(token, &cwd)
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

    /// A hinter in a directory holding `entries`, with its snapshot read.
    fn hinter_seeing(entries: &[(&str, bool)]) -> (tempfile::TempDir, FshellHinter) {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, is_dir) in entries {
            let path = dir.path().join(name);
            if *is_dir {
                std::fs::create_dir(&path).expect("mkdir");
            } else {
                std::fs::write(&path, b"").expect("write");
            }
        }
        let env = fshell_engine::Env::new();
        env.set_cwd(dir.path().to_path_buf());
        let mut h = FshellHinter::default().with_env(env);
        // The first request starts the background read.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while h.path_hint("x ./").is_none() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        (dir, h)
    }

    #[test]
    fn path_hint_extends_a_quoted_non_ascii_name() {
        let (_dir, mut h) = hinter_seeing(&[("äöx", false), ("src", true)]);
        assert_eq!(h.path_hint("cat './ä").as_deref(), Some("öx"));
        assert_eq!(h.path_hint("cat ./s").as_deref(), Some("rc/"));
    }

    #[test]
    fn path_hint_continues_a_name_with_spaces_in_its_quoting() {
        let (_dir, mut h) = hinter_seeing(&[("Application Support", true)]);
        assert_eq!(
            h.path_hint("cd ./Appl").as_deref(),
            Some("ication\\ Support/")
        );
        assert_eq!(
            h.path_hint("cd ./Application\\ S").as_deref(),
            Some("upport/")
        );
        assert_eq!(
            h.path_hint("cd \"./Appl").as_deref(),
            Some("ication Support/")
        );
    }

    #[test]
    fn path_hint_stops_at_a_closed_quote_or_trailing_space() {
        let (_dir, mut h) = hinter_seeing(&[("src", true)]);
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
