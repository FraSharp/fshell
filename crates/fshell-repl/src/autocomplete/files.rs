// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Filesystem path drilling, fuzzy matching, and metadata lookups.

use super::types::{CompletionCancel, CompletionCandidate, CompletionKind, TextSpan};
use crate::fuzzy;
use fshell_core::{FxIndexMap, Val};
use fshell_engine::Env;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub(crate) const DIRECTORY_SNAPSHOT_TTL: Duration = Duration::from_millis(400);
const MAX_CACHED_DIRECTORIES: usize = 64;
const MAX_CACHED_DIRECTORY_ENTRIES: usize = 2000;

type DirectoryEntries = Arc<Vec<(String, bool)>>;

struct DirectorySnapshot {
    loaded_at: Instant,
    entries: DirectoryEntries,
}

// Completion runs on the REPL's blocking worker. Reuse bounded directory snapshots across
// adjacent keystrokes so a live completion session does not rescan its directory per key.
static DIRECTORY_SNAPSHOTS: LazyLock<Mutex<FxIndexMap<std::path::PathBuf, DirectorySnapshot>>> =
    LazyLock::new(|| Mutex::new(FxIndexMap::default()));

pub fn complete_files(last_word: &str, pos: usize) -> Vec<CompletionCandidate> {
    complete_files_at(last_word, pos, std::path::Path::new("."), None)
}

/// Complete filesystem paths relative to the shell's logical working directory.
pub fn complete_files_at(
    last_word: &str,
    pos: usize,
    cwd: &std::path::Path,
    cancel: Option<&CompletionCancel>,
) -> Vec<CompletionCandidate> {
    let word_len = last_word.len();
    let typed = TypedPath::parse(last_word);
    let search_dir = if typed.directory.is_empty() {
        // An empty directory part means "the current directory". Treating it
        // as `cwd.join("")` and taking that path's parent would turn the cwd
        // itself into a filename prefix.
        cwd.to_path_buf()
    } else {
        cwd.join(&typed.directory)
    };
    let file_prefix = typed.name;
    let written_directory = typed.written_directory;
    let dir_to_read = search_dir;

    let perform_read = move || {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Vec::new();
        }
        let prepared = fuzzy::PreparedQuery::new(&file_prefix);
        // The heap's maximum is the worst retained match: lower score, then
        // lexicographically later name. Bound results, never directory coverage.
        let mut scored: BinaryHeap<(Reverse<isize>, String, bool)> = BinaryHeap::new();
        if !visit_directory(&dir_to_read, cancel, |name, is_dir, kind| {
            if let Some(score) = fuzzy::fuzzy_score_prepared(&prepared, name, kind) {
                let better = scored.peek().is_none_or(|worst| {
                    Reverse(score) < worst.0
                        || (Reverse(score) == worst.0 && name < worst.1.as_str())
                });
                if scored.len() < fuzzy::MAX_RESULTS {
                    scored.push((Reverse(score), name.to_owned(), is_dir));
                } else if better && let Some(mut worst) = scored.peek_mut() {
                    *worst = (Reverse(score), name.to_owned(), is_dir);
                }
            }
        }) {
            return Vec::new();
        }

        scored
            .into_sorted_vec()
            .into_iter()
            .map(|(_, name, is_dir)| {
                let mut final_value = format!("{written_directory}{}", spell_name(&name));
                if is_dir {
                    final_value.push('/');
                }

                // Skip per-entry metadata syscalls once superseded; the worker
                // discards this generation anyway.
                let desc = if is_dir {
                    Some("Directory".to_string())
                } else if cancel.is_some_and(|c| c.is_cancelled()) {
                    None
                } else {
                    file_completion_description(&dir_to_read, &name, false)
                };
                let item_kind = if is_dir {
                    CompletionKind::Directory
                } else {
                    CompletionKind::File
                };

                let mut cand = CompletionCandidate::new(
                    final_value,
                    item_kind,
                    TextSpan::new(pos.saturating_sub(word_len), pos),
                );
                if let Some(d) = desc {
                    cand = cand.with_description(d);
                }
                cand
            })
            .collect()
    };

    perform_read()
}

/// The path a partially typed word names, split where completion works on it.
struct TypedPath {
    /// The text of the directory part (up to and including the last `/`),
    /// with quotes and escapes removed and `~`/`$VAR` expanded.
    directory: String,
    /// The text after the last `/`: what entry names are matched against.
    name: String,
    /// The directory part exactly as typed, with a quote still open at its
    /// end closed, so a completed name can follow it as written.
    written_directory: String,
    /// The quote still open at the end of the word, if any.
    open_quote: Option<char>,
    /// Whether the word ends by closing a quote.
    ends_closed: bool,
}

impl TypedPath {
    /// Decode `word` the way the shell will read it: single quotes are
    /// literal; inside double quotes a backslash escapes `"`, `\`, `$`, `{`
    /// and `}`; outside quotes a backslash escapes a space or a shell syntax
    /// character and is kept before anything else (see docs/LANGUAGE.md); a
    /// leading unquoted `~` is the home directory and unquoted `$VAR` and
    /// `${VAR}` are environment variables. A quote left open is completed
    /// against.
    fn parse(word: &str) -> Self {
        #[derive(Clone, Copy, PartialEq)]
        enum Quote {
            None,
            Single,
            Double,
        }
        let mut quote = Quote::None;
        let mut text = String::new();
        // Text length and quote state after the last `/` seen, and its byte
        // position in `word`.
        let mut split: Option<(usize, Quote, usize)> = None;
        let mut chars = word.char_indices().peekable();
        while let Some((index, c)) = chars.next() {
            match (quote, c) {
                (Quote::Single, '\'') | (Quote::Double, '"') => quote = Quote::None,
                (Quote::None, '\'') => quote = Quote::Single,
                (Quote::None, '"') => quote = Quote::Double,
                (Quote::Double, '\\') => match chars.peek() {
                    Some(&(_, next @ ('"' | '\\' | '$' | '{' | '}'))) => {
                        text.push(next);
                        chars.next();
                    }
                    _ => text.push('\\'),
                },
                (Quote::None, '\\') => match chars.peek() {
                    Some(&(_, next)) if is_structural_escape(next) => {
                        text.push(next);
                        chars.next();
                    }
                    _ => text.push('\\'),
                },
                (Quote::None, '~') if index == 0 => match std::env::var("HOME") {
                    Ok(home) => text.push_str(&home),
                    Err(_) => text.push('~'),
                },
                (Quote::None, '$') => {
                    let braced = chars.peek().is_some_and(|&(_, next)| next == '{');
                    if braced {
                        chars.next();
                    }
                    let mut name = String::new();
                    while let Some(&(_, next)) = chars.peek() {
                        if braced && next == '}' {
                            chars.next();
                            break;
                        }
                        if !braced && !(next.is_alphanumeric() || next == '_') {
                            break;
                        }
                        name.push(next);
                        chars.next();
                    }
                    match std::env::var(&name) {
                        Ok(value) if !name.is_empty() => text.push_str(&value),
                        _ if braced => text.push_str(&format!("${{{name}}}")),
                        _ => {
                            text.push('$');
                            text.push_str(&name);
                        }
                    }
                }
                (_, c) => {
                    text.push(c);
                    if c == '/' {
                        split = Some((text.len(), quote, index + 1));
                    }
                }
            }
        }
        let open_quote = match quote {
            Quote::None => None,
            Quote::Single => Some('\''),
            Quote::Double => Some('"'),
        };
        let ends_closed = open_quote.is_none() && word.ends_with(['\'', '"']);
        match split {
            None => TypedPath {
                directory: String::new(),
                name: text,
                written_directory: String::new(),
                open_quote,
                ends_closed,
            },
            Some((text_len, quote, word_len)) => {
                let mut written_directory = word[..word_len].to_string();
                match quote {
                    Quote::None => {}
                    Quote::Single => written_directory.push('\''),
                    Quote::Double => written_directory.push('"'),
                }
                TypedPath {
                    directory: text[..text_len].to_string(),
                    name: text[text_len..].to_string(),
                    written_directory,
                    open_quote,
                    ends_closed,
                }
            }
        }
    }
}

/// The text that would complete `word` to the shortest entry of its
/// directory that extends what was typed, written for the quoting the word is
/// in, or `None` when there is no such entry or the directory has not been
/// read yet. Prompt redraws call this, so it never waits on the filesystem: a
/// directory without a fresh snapshot is read in the background and hinted on
/// a later redraw.
pub fn path_hint(word: &str, cwd: &std::path::Path) -> Option<String> {
    let typed = TypedPath::parse(word);
    if typed.ends_closed {
        return None;
    }
    let dir = if typed.directory.is_empty() {
        cwd.to_path_buf()
    } else {
        cwd.join(&typed.directory)
    };
    let entries = snapshot_or_refresh(&dir)?;
    let (name, is_dir) = entries
        .iter()
        .filter(|(name, _)| name.len() > typed.name.len() && name.starts_with(&typed.name))
        .min_by(|(a, _), (b, _)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))?;
    let rest = &name[typed.name.len()..];
    let mut hint = match typed.open_quote {
        Some('\'') if rest.contains('\'') => return None,
        Some('\'') => rest.to_string(),
        Some(_) => {
            let mut escaped = String::with_capacity(rest.len());
            for c in rest.chars() {
                if matches!(c, '"' | '\\' | '$' | '`' | '{' | '}') {
                    escaped.push('\\');
                }
                escaped.push(c);
            }
            escaped
        }
        None => {
            let mut escaped = String::with_capacity(rest.len());
            for c in rest.chars() {
                if is_structural_escape(c) {
                    escaped.push('\\');
                } else if matches!(c, '\'' | '"' | '\\' | '$' | '`' | '*' | '?' | '#' | '!') {
                    return None;
                }
                escaped.push(c);
            }
            escaped
        }
    };
    if *is_dir {
        hint.push('/');
    }
    Some(hint)
}

/// A fresh snapshot of `dir`, or `None` after starting a background read that
/// publishes one. Concurrent requests for the same directory share one read.
fn snapshot_or_refresh(dir: &std::path::Path) -> Option<DirectoryEntries> {
    static READING: LazyLock<Mutex<std::collections::HashSet<std::path::PathBuf>>> =
        LazyLock::new(Default::default);
    let fresh = DIRECTORY_SNAPSHOTS.lock().ok().and_then(|cache| {
        cache
            .get(dir)
            .filter(|snapshot| snapshot.loaded_at.elapsed() < DIRECTORY_SNAPSHOT_TTL)
            .map(|snapshot| Arc::clone(&snapshot.entries))
    });
    if fresh.is_some() {
        return fresh;
    }
    let dir = dir.to_path_buf();
    if READING
        .lock()
        .is_ok_and(|mut reading| reading.insert(dir.clone()))
    {
        std::thread::spawn(move || {
            visit_directory(&dir, None, |_, _, _| {});
            if let Ok(mut reading) = READING.lock() {
                reading.remove(&dir);
            }
        });
    }
    None
}

/// Characters a backslash makes literal in an unquoted word in both native
/// fsh and POSIX shells; native fsh keeps the backslash before any other.
fn is_structural_escape(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | ';' | '|' | '&' | '<' | '>' | '(' | ')' | '{' | '}' | '[' | ']'
    )
}

/// Spell an entry name so the shell reads it back exactly.
///
/// A name of ordinary characters is written as is. Spaces and shell syntax
/// characters take a backslash, which both engines remove. Any other special
/// character — a quote, `$`, a glob character, a backslash — means the name
/// is single-quoted, or double-quoted when it holds a single quote. The quote
/// is closed around the name alone, so a directory's `/` follows it and the
/// path can be continued.
fn spell_name(name: &str) -> String {
    let ordinary = |c: char| {
        c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | ',' | '@' | '%' | ':' | '=')
    };
    if name.chars().all(ordinary) && !name.starts_with('~') {
        return name.to_string();
    }
    if name.chars().all(|c| ordinary(c) || is_structural_escape(c)) && !name.starts_with('~') {
        let mut spelled = String::with_capacity(name.len() + 4);
        for c in name.chars() {
            if is_structural_escape(c) {
                spelled.push('\\');
            }
            spelled.push(c);
        }
        return spelled;
    }
    if !name.contains('\'') {
        return format!("'{name}'");
    }
    let mut spelled = String::from('"');
    for c in name.chars() {
        if matches!(c, '"' | '\\' | '$' | '`' | '{' | '}') {
            spelled.push('\\');
        }
        spelled.push(c);
    }
    spelled.push('"');
    spelled
}

/// Visit every entry, caching only complete small snapshots. Large directories
/// stream through the visitor instead of allocating or caching an unbounded list.
/// False means cancellation or an incomplete read; never publish that snapshot.
///
/// `dir` is absolute: the shell's working directory is not the process's.
fn visit_directory(
    dir: &std::path::Path,
    cancel: Option<&CompletionCancel>,
    mut visit: impl FnMut(&str, bool, fuzzy::FuzzyKind),
) -> bool {
    debug_assert!(
        dir.is_absolute(),
        "completion reads {dir:?} relative to nothing"
    );
    let cache_key = dir.to_path_buf();
    let cached = DIRECTORY_SNAPSHOTS.lock().ok().and_then(|cache| {
        cache
            .get(&cache_key)
            .filter(|snapshot| snapshot.loaded_at.elapsed() < DIRECTORY_SNAPSHOT_TTL)
            .map(|snapshot| Arc::clone(&snapshot.entries))
    });
    if let Some(entries) = cached {
        let kind = fuzzy::choose_kind(entries.len());
        for (index, (name, is_dir)) in entries.iter().enumerate() {
            if index.is_multiple_of(64) && cancel.is_some_and(CompletionCancel::is_cancelled) {
                return false;
            }
            visit(name, *is_dir, kind);
        }
        return !cancel.is_some_and(CompletionCancel::is_cancelled);
    }

    let Ok(mut reader) = std::fs::read_dir(dir) else {
        return false;
    };
    let loaded_at = Instant::now();
    let mut entries = Vec::new();
    let mut complete = false;
    while entries.len() <= MAX_CACHED_DIRECTORY_ENTRIES {
        if entries.len().is_multiple_of(64) && cancel.is_some_and(CompletionCancel::is_cancelled) {
            return false;
        }
        match reader.next() {
            None => {
                complete = true;
                break;
            }
            Some(Err(_)) => return false,
            Some(Ok(entry)) => entries.push(directory_entry(entry)),
        }
    }
    let kind = fuzzy::choose_kind(entries.len());
    for (index, (name, is_dir)) in entries.iter().enumerate() {
        if index.is_multiple_of(64) && cancel.is_some_and(CompletionCancel::is_cancelled) {
            return false;
        }
        visit(name, *is_dir, kind);
    }
    if !complete {
        for (index, entry) in reader.enumerate() {
            if index.is_multiple_of(64) && cancel.is_some_and(CompletionCancel::is_cancelled) {
                return false;
            }
            let Ok(entry) = entry else {
                return false;
            };
            let (name, is_dir) = directory_entry(entry);
            visit(&name, is_dir, kind);
        }
    }
    if cancel.is_some_and(CompletionCancel::is_cancelled) {
        return false;
    }
    if complete && let Ok(mut cache) = DIRECTORY_SNAPSHOTS.lock() {
        if !cache.contains_key(&cache_key) && cache.len() >= MAX_CACHED_DIRECTORIES {
            cache.shift_remove_index(0);
        }
        cache.insert(
            cache_key,
            DirectorySnapshot {
                loaded_at,
                entries: Arc::new(entries),
            },
        );
    }
    true
}

fn directory_entry(entry: std::fs::DirEntry) -> (String, bool) {
    let name = entry.file_name().to_string_lossy().into_owned();
    let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
    (name, is_dir)
}

pub fn file_completion_description(
    dir: &std::path::Path,
    name: &str,
    is_dir: bool,
) -> Option<String> {
    let path = dir.join(name);
    let meta = std::fs::symlink_metadata(&path).ok()?;

    if meta.is_symlink() {
        let target = std::fs::read_link(&path).ok()?;
        return Some(format!("→ {}", target.display()));
    }

    if is_dir {
        let count = std::fs::read_dir(&path).map(|e| e.count()).unwrap_or(0);
        let label = if count == 1 { "item" } else { "items" };
        Some(format!("{} {}", count, label))
    } else {
        let size = meta.len();
        let size_str = if size < 1024 {
            format!("{} B", size)
        } else if size < 1024 * 1024 {
            format!("{:.1} KB", size as f64 / 1024.0)
        } else if size < 1024 * 1024 * 1024 {
            format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
        } else {
            format!("{:.1} GB", size as f64 / (1024.0 * 1024.0 * 1024.0))
        };
        Some(size_str)
    }
}

/// The fields the stage feeding `upstream` produces.
///
/// The producer declares them in its builtin contract, so `ls | filter <TAB>`
/// offers what `ls` actually emits and a new query builtin needs no change
/// here. A depth-first chain (`ls | map name | sort <TAB>`) resolves to the
/// leftmost stage: what the rest of the pipeline passes through is that same
/// set of fields.
pub fn get_upstream_keys(upstream: &str, env: &Env) -> Vec<String> {
    let upstream_trimmed = upstream.trim();
    if upstream_trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(fields) = declared_fields(upstream_trimmed, env) {
        return fields;
    }
    if let Some(idx) = upstream_trimmed.rfind('$') {
        let var_part = &upstream_trimmed[idx + 1..];
        let var_name: String = var_part
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if let Some(val) = env.vars.read().get(&var_name) {
            return get_val_keys(val);
        }
    }
    Vec::new()
}

/// Ask the first stage of a pipeline what it emits.
fn declared_fields(pipeline: &str, env: &Env) -> Option<Vec<String>> {
    let producer = pipeline.split('|').next()?.trim();
    let mut words = producer.split_whitespace();
    let command = words.next()?;
    let args: Vec<Val> = words.map(|word| Val::String(word.to_string())).collect();
    let schema = env.builtin_contract(command).schema?;
    Some(
        schema(&args)
            .iter()
            .map(|field| (*field).to_string())
            .collect(),
    )
}

pub fn get_val_keys(val: &Val) -> Vec<String> {
    match val {
        Val::Map(map) => map.keys().map(|k| k.as_str().to_string()).collect(),
        Val::List(list) => {
            if let Some(Val::Map(map)) = list.iter().find(|item| matches!(item, Val::Map(_))) {
                map.keys().map(|k| k.as_str().to_string()).collect()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::types::CompletionGeneration;
    use super::*;

    #[test]
    fn typed_words_decode_to_the_path_the_shell_reads() {
        let parse = |word| {
            let typed = TypedPath::parse(word);
            (typed.directory, typed.name, typed.written_directory)
        };
        let owned = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        assert_eq!(parse("Appl"), owned("", "Appl", ""));
        assert_eq!(parse("a\\ b/c"), owned("a b/", "c", "a\\ b/"));
        assert_eq!(parse("\"a b/c"), owned("a b/", "c", "\"a b/\""));
        assert_eq!(parse("'a b'/c d"), owned("a b/", "c d", "'a b'/"));
        assert_eq!(parse("x\\*/y"), owned("x\\*/", "y", "x\\*/"));
        assert_eq!(parse("\"a\\\"b/"), owned("a\"b/", "", "\"a\\\"b/\""));
        if let Ok(home) = std::env::var("HOME") {
            assert_eq!(parse("~/x").0, format!("{home}/"));
            assert_eq!(parse("'~'/x").0, "~/");
        }
    }

    #[test]
    fn names_are_spelled_so_the_shell_reads_them_back() {
        assert_eq!(spell_name("plain-name.txt"), "plain-name.txt");
        assert_eq!(spell_name("Application Support"), "Application\\ Support");
        assert_eq!(spell_name("a(b)[c]"), "a\\(b\\)\\[c\\]");
        assert_eq!(spell_name("glob*"), "'glob*'");
        assert_eq!(spell_name("$HOME"), "'$HOME'");
        assert_eq!(spell_name("~tilde"), "'~tilde'");
        assert_eq!(spell_name("it's \"x\""), "\"it's \\\"x\\\"\"");
        for name in [
            "Application Support",
            "a(b)",
            "glob*",
            "it's",
            "x\\y",
            "~t",
            "{a}",
        ] {
            let spelled = spell_name(name);
            assert_eq!(
                TypedPath::parse(&format!("{spelled}/")).directory,
                format!("{name}/")
            );
        }
    }

    #[test]
    fn large_directory_matches_beyond_the_snapshot_limit() {
        let directory = tempfile::tempdir().unwrap();
        for index in 0..3000 {
            std::fs::write(directory.path().join(format!("entry{index:04}")), b"").unwrap();
        }
        let target = std::fs::read_dir(directory.path())
            .unwrap()
            .nth(MAX_CACHED_DIRECTORY_ENTRIES + 100)
            .unwrap()
            .unwrap()
            .file_name()
            .to_string_lossy()
            .into_owned();
        let candidates = complete_files_at(&target, target.len(), directory.path(), None);
        assert!(candidates.iter().any(|candidate| candidate.value == target));
        let candidates = complete_files_at("", 0, directory.path(), None);
        assert_eq!(candidates.len(), fuzzy::MAX_RESULTS);
        assert_eq!(candidates.first().unwrap().value, "entry0000");
        assert_eq!(candidates.last().unwrap().value, "entry0049");
        assert!(
            !DIRECTORY_SNAPSHOTS
                .lock()
                .unwrap()
                .contains_key(directory.path()),
            "large directories must not become partial or unbounded cache entries"
        );
    }

    #[test]
    fn cancelled_visit_does_not_publish_a_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("entry"), b"").unwrap();
        let generation = Arc::new(CompletionGeneration::default());
        let cancel = CompletionCancel::new(0, generation.clone());
        assert!(!visit_directory(
            directory.path(),
            Some(&cancel),
            |_, _, _| generation.advance(1)
        ));
        assert!(
            !DIRECTORY_SNAPSHOTS
                .lock()
                .unwrap()
                .contains_key(directory.path())
        );
        assert_eq!(
            complete_files_at("entry", 5, directory.path(), None).len(),
            1
        );
    }
}
