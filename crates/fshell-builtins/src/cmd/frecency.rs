// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::error::BuiltinError;
use crate::utils::resolve_user_path;
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::lock::Mutex;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, OptionSyntax, Positional, Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct FrecencyEntry {
    pub frequency: f64,
    pub last_visited: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct FrecencyDb {
    pub paths: std::collections::HashMap<String, FrecencyEntry>,
}

/// Directories a visit keeps in the database, and the size it is trimmed to once
/// it grows past that. A visit rewrites the file, so the cap bounds the work a
/// `cd` schedules as well as the file.
const MAX_ENTRIES: usize = 2000;
const TRIM_TO: usize = 1600;

struct FrecencyCache {
    db: FrecencyDb,
    db_path: PathBuf,
    _loaded_at: Instant,
}

static FRECENCY_CACHE: Mutex<Option<FrecencyCache>> = Mutex::new(None);
/// The number of the latest snapshot a visit took, and of the latest one on disk.
static SNAPSHOTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PERSISTED: Mutex<u64> = Mutex::new(0);

/// Loads the frecency database from disk.
///
/// A corrupt file is quarantined (renamed aside) rather than treated as an
/// empty database: silently defaulting and then overwriting would destroy the
/// user's entire `z` history on a single bad parse.
fn load_frecency_db(db_path: &PathBuf) -> Result<FrecencyDb, String> {
    if !db_path.exists() {
        return Ok(FrecencyDb::default());
    }
    let content =
        std::fs::read_to_string(db_path).map_err(|e| format!("Failed to read frecency DB: {e}"))?;
    match serde_json::from_str::<FrecencyDb>(&content) {
        Ok(db) => Ok(db),
        Err(e) => {
            let backup = db_path.with_extension("db.corrupt");
            let _ = std::fs::rename(db_path, &backup);
            fshell_core::debug_log!(
                "frecency DB was corrupt ({e}); moved to {}",
                backup.display()
            );
            Ok(FrecencyDb::default())
        }
    }
}

/// Persists the database so a reader sees the previous file or the new one,
/// never part of either, and so visits recorded at the same time stage through
/// files of their own rather than truncating each other's.
fn write_frecency_db_atomic(db_path: &Path, db: &FrecencyDb) -> std::io::Result<()> {
    let content = serde_json::to_string_pretty(db)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fshell_engine::settings::write_atomically(db_path, content.as_bytes())
}

fn get_frecency_db(db_path: &PathBuf) -> Result<FrecencyDb, String> {
    let mut cache = FRECENCY_CACHE.lock();
    if let Some(ref cached) = *cache
        && cached.db_path == *db_path
    {
        return Ok(cached.db.clone());
    }
    // Cache miss: load from disk
    let db = load_frecency_db(db_path)?;
    *cache = Some(FrecencyCache {
        db: db.clone(),
        db_path: db_path.clone(),
        _loaded_at: Instant::now(),
    });
    Ok(db)
}

fn with_frecency_db<T>(db_path: &PathBuf, f: impl FnOnce(&FrecencyDb) -> T) -> Result<T, String> {
    let mut cache = FRECENCY_CACHE.lock();
    if let Some(ref cached) = *cache
        && cached.db_path == *db_path
    {
        return Ok(f(&cached.db));
    }
    let db = load_frecency_db(db_path)?;
    let result = f(&db);
    *cache = Some(FrecencyCache {
        db,
        db_path: db_path.clone(),
        _loaded_at: Instant::now(),
    });
    Ok(result)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// What `z` ranks an entry by: how often it was visited, decayed by how long ago
/// that was.
fn score(entry: &FrecencyEntry, now: u64) -> f64 {
    entry.frequency * age_factor(now.saturating_sub(entry.last_visited))
}

/// Keep the best-ranked entries when the database outgrows `max`. Trimming to a
/// smaller `keep` leaves room for several visits before the next trim.
fn trim_to_capacity(db: &mut FrecencyDb, now: u64, max: usize, keep: usize) {
    if db.paths.len() <= max {
        return;
    }
    let mut entries: Vec<(String, FrecencyEntry)> = db.paths.drain().collect();
    entries.sort_by(|a, b| {
        score(&b.1, now)
            .partial_cmp(&score(&a.1, now))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    entries.truncate(keep);
    db.paths = entries.into_iter().collect();
}

pub fn get_frecency_db_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("FSH_Z_DB_PATH")
        && !path.is_empty()
    {
        return Some(PathBuf::from(path));
    }
    fshell_engine::config_dir().map(|d| d.join("frecency.db"))
}

pub fn log_frecency_visit(path: &std::path::Path) -> Result<(), Diagnostic> {
    let path_str = path.to_string_lossy().to_string();
    let db_path = match get_frecency_db_path() {
        Some(p) => p,
        None => return Ok(()),
    };

    if let Some(parent) = db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let now = unix_now();
    // The visit updates the cache under its lock and numbers the snapshot
    // there, so a higher number always holds every earlier visit.
    let (snapshot, generation) = {
        let mut cache = FRECENCY_CACHE.lock();
        if !cache
            .as_ref()
            .is_some_and(|cached| cached.db_path == db_path)
        {
            // If the existing database cannot be read, skip logging rather
            // than overwrite it.
            match load_frecency_db(&db_path) {
                Ok(db) => {
                    *cache = Some(FrecencyCache {
                        db,
                        db_path: db_path.clone(),
                        _loaded_at: Instant::now(),
                    });
                }
                Err(e) => {
                    fshell_core::debug_log!("frecency visit not recorded: {e}");
                    return Ok(());
                }
            }
        }
        let Some(cached) = cache.as_mut() else {
            return Ok(());
        };
        let entry = cached.db.paths.entry(path_str).or_insert(FrecencyEntry {
            frequency: 0.0,
            last_visited: now,
        });
        entry.frequency += 1.0;
        entry.last_visited = now;
        trim_to_capacity(&mut cached.db, now, MAX_ENTRIES, TRIM_TO);
        (
            cached.db.clone(),
            SNAPSHOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
        )
    };

    // Persist off the hot path: `cd`/`z` shouldn't block on disk I/O. Writers
    // can finish in any order, so one that finds a newer snapshot already on
    // disk leaves it there.
    std::thread::spawn(move || {
        let mut persisted = PERSISTED.lock();
        if generation <= *persisted {
            return;
        }
        match write_frecency_db_atomic(db_path.as_path(), &snapshot) {
            Ok(()) => *persisted = generation,
            Err(e) => fshell_core::debug_log!("failed to persist frecency DB: {e}"),
        }
    });

    Ok(())
}

/// The directories `z` may offer: visits whose path is still a directory,
/// contains every fragment (case-insensitively) and, with `subdirectory_only`,
/// lies strictly below `cwd`. Best-ranked first, equal scores ordered by path so
/// a listing does not reshuffle between runs.
///
/// A path that no longer exists stays in the database rather than being dropped
/// on sight: an unmounted volume returns with its history, and the cap collects
/// the entries nothing matches.
fn ranked_candidates(
    db: &FrecencyDb,
    fragments: &[String],
    subdirectory_only: bool,
    cwd: Option<&Path>,
    now: u64,
) -> Vec<(String, f64)> {
    let mut candidates: Vec<(String, f64)> = db
        .paths
        .iter()
        .filter(|(path, _)| Path::new(path).is_dir())
        .filter(|(path, _)| {
            let path_lower = path.to_lowercase();
            fragments
                .iter()
                .all(|fragment| path_lower.contains(fragment))
        })
        .filter(|(path, _)| {
            if !subdirectory_only {
                return true;
            }
            let Some(cwd) = cwd else {
                return false;
            };
            let candidate = Path::new(path);
            candidate.starts_with(cwd) && candidate != cwd
        })
        .map(|(path, entry)| (path.clone(), score(entry, now)))
        .collect();

    candidates.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    candidates
}

/// Helper to find the highest-ranked frecent directory matching a set of query fragments.
/// If `subdirectory_only` is true, results are restricted to subdirectories of the current directory.
pub fn resolve_z_match(
    fragments: &[String],
    subdirectory_only: bool,
    cwd: Option<&std::path::Path>,
) -> Result<PathBuf, String> {
    let db_path = match get_frecency_db_path() {
        Some(p) => p,
        None => return Err("HOME not set".to_string()),
    };

    let db = get_frecency_db(&db_path)?;

    ranked_candidates(&db, fragments, subdirectory_only, cwd, unix_now())
        .first()
        .map(|(path, _)| PathBuf::from(path))
        .ok_or_else(|| {
            BuiltinError::NotFound {
                cmd: "z".into(),
                what: format!("directory matching {:?}", fragments),
                span: None,
            }
            .to_string()
        })
}

/// Recency multiplier for a directory entry: visits within the last hour count
/// 4×, last day 2×, last week 1×, older 0.5×.
fn age_factor(age_secs: u64) -> f64 {
    if age_secs < 3600 {
        4.0
    } else if age_secs < 86400 {
        2.0
    } else if age_secs < 604800 {
        1.0
    } else {
        0.5
    }
}

const KEYWORDS: Positional = Positional {
    name: "KEYWORD",
    kind: ValueKind::Text,
    description: "",
    required: false,
};

/// `KEYWORD`s as fragments of the path to match, lowercased, and whether a
/// `/` among them limits the match to directories below the current one.
fn match_terms(args: &Arguments) -> (Vec<String>, bool) {
    let mut fragments = Vec::new();
    let mut subdirectory_only = false;
    for word in args.rest().iter().map(Val::to_text) {
        if word == "/" {
            subdirectory_only = true;
        } else {
            fragments.push(word.to_lowercase());
        }
    }
    (fragments, subdirectory_only)
}

pub static Z: CommandSpec = CommandSpec {
    name: "z",
    aliases: &[],
    summary: "Jump to a frequently used directory",
    description: "Changes to the highest-ranked directory whose path contains every \
        KEYWORD, case-insensitively, ranking by how often and how recently `cd` \
        visited it. A KEYWORD that names a directory changes to it directly, `-` \
        returns to `$OLDPWD`, and a `/` among the KEYWORDs limits the match to \
        directories below this one. Without KEYWORDs it emits the 20 best-ranked \
        directories as records with `path` and `score`.",
    notes: "",
    signature: Signature {
        rest: Some(KEYWORDS),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "z proj api",
            explanation: "The best-ranked directory whose path has `proj` and `api` in it.",
        },
        Example {
            input: "z | head -n 5",
            explanation: "The five best-ranked directories.",
        },
    ],
    related: &["zi", "cd"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn z_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let words = args.rest();
    if words.is_empty() {
        let db_path = match get_frecency_db_path() {
            Some(p) => p,
            None => return Err("HOME not set".to_string().into()),
        };
        let now = unix_now();

        let scored = with_frecency_db(&db_path, |db| ranked_candidates(db, &[], false, None, now))
            .unwrap_or_default();

        tokio::spawn(async move {
            for (path, score) in scored.iter().take(20) {
                let mut m = fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                m.insert(ustr::ustr("path"), Val::String(path.clone()));
                m.insert(ustr::ustr("score"), Val::Float(*score));
                let payload = PipelinePayload::Data(Arc::new(Val::Map(m)));
                if tx.send(payload).await.is_err() {
                    break;
                }
            }
        });
        return Ok(());
    }

    // Check if it's "-" first
    let is_dash = words.len() == 1 && words[0].to_text() == "-";
    if is_dash {
        let oldpwd = match env.vars.read().get("OLDPWD") {
            Some(Val::String(path)) => PathBuf::from(path),
            Some(value) => PathBuf::from(value.to_text()),
            None => return Err("z: OLDPWD not set".to_string().into()),
        };
        let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(
            oldpwd.display().to_string(),
        ))));
        crate::utils::change_dir_and_update_caps(&oldpwd, env)?;
        let _ = log_frecency_visit(&oldpwd);
        drop(tx);
        return Ok(());
    }

    // If there is a single argument that represents an existing directory (exact match)
    if let [word] = words {
        let expanded = resolve_user_path(&word.to_text(), env);
        if expanded.is_dir()
            && let Ok(target_path) = std::fs::canonicalize(&expanded)
        {
            crate::utils::change_dir_and_update_caps(&target_path, env)?;
            let _ = log_frecency_visit(&target_path);
            drop(tx);
            return Ok(());
        }
    }

    let (fragments, subdirectory_only) = match_terms(&args);
    let target = resolve_z_match(&fragments, subdirectory_only, Some(&env.cwd()))?;

    // Optional echo matched path if _ZO_ECHO == 1 or Z_ECHO == 1
    let echo_matched = std::env::var("_ZO_ECHO").unwrap_or_default() == "1"
        || std::env::var("Z_ECHO").unwrap_or_default() == "1";
    if echo_matched {
        let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(
            target.display().to_string(),
        ))));
    }

    crate::utils::change_dir_and_update_caps(&target, env)?;
    let _ = log_frecency_visit(&target);

    drop(tx);
    Ok(())
}

pub static ZI: CommandSpec = CommandSpec {
    name: "zi",
    aliases: &[],
    summary: "Pick a frequently used directory interactively",
    description: "Lists the directories `z` would match for the KEYWORDs, best-ranked \
        first, and changes to the one you pick: through `fzf` when it is installed \
        (`$_ZO_FZF_OPTS` adds options), otherwise from a numbered list.",
    notes: "",
    signature: Signature {
        rest: Some(KEYWORDS),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
    examples: &[Example {
        input: "zi src",
        explanation: "Choose among the visited directories with `src` in the path.",
    }],
    related: &["z", "cd"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn zi_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let (fragments, subdirectory_only) = match_terms(&args);

    let db_path = match get_frecency_db_path() {
        Some(p) => p,
        None => return Err("HOME not set".to_string().into()),
    };

    if !db_path.exists() {
        return Err("No frecency history yet. cd into directories first!"
            .to_string()
            .into());
    }

    let db = load_frecency_db(&db_path)?;
    let scored = ranked_candidates(
        &db,
        &fragments,
        subdirectory_only,
        Some(&env.cwd()),
        unix_now(),
    );

    if scored.is_empty() {
        return Err(BuiltinError::NotFound {
            cmd: "zi".into(),
            what: format!("directory matching {:?}", fragments),
            span,
        }
        .into());
    }

    let candidates: Vec<String> = scored.into_iter().map(|(p, _)| p).collect();

    // Try to run fzf
    let fzf_opts = std::env::var("_ZO_FZF_OPTS").unwrap_or_default();
    let mut args_list = vec!["--height", "40%", "--reverse"];
    if !fzf_opts.is_empty() {
        for opt in fzf_opts.split_whitespace() {
            args_list.push(opt);
        }
    }

    let mut use_fallback = false;
    let _terminal = fshell_engine::lend_terminal_to_child(env)?;
    let selected_path = match std::process::Command::new("fzf")
        .args(&args_list)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
    {
        Ok(mut child) => {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                for path in &candidates {
                    let _ = writeln!(stdin, "{}", path);
                }
            }

            match child.wait_with_output() {
                Ok(output) => {
                    if output.status.success() {
                        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
                        if selected.is_empty() {
                            return Err(Diagnostic::for_code(
                                ErrorCode::Cancelled,
                                "Interactive selection cancelled",
                            )
                            .maybe_with_span(span));
                        }
                        selected
                    } else {
                        return Err(Diagnostic::for_code(
                            ErrorCode::Cancelled,
                            "Interactive selection cancelled",
                        )
                        .maybe_with_span(span));
                    }
                }
                Err(_) => {
                    use_fallback = true;
                    String::new()
                }
            }
        }
        Err(_) => {
            use_fallback = true;
            String::new()
        }
    };

    let target_path = if use_fallback {
        println!("fzf not found. Falling back to built-in selection:");
        let displayed_count = std::cmp::min(candidates.len(), 10);
        for (i, candidate) in candidates.iter().enumerate().take(displayed_count) {
            println!("{}) {}", i + 1, candidate);
        }
        print!("Select directory (1-{}, or q to cancel): ", displayed_count);
        use std::io::Write;
        let _ = std::io::stdout().flush();

        // The prompt reads a line, so it needs the terminal's own discipline
        // even while the session holds it raw for the line editor.
        let _cooked = fshell_engine::cook_terminal_for_reading().map_err(|error| {
            Diagnostic::from_io("zi: cannot prepare the terminal for the prompt", &error)
                .maybe_with_span(span.clone())
        })?;

        let mut input = String::new();
        let read_res = std::io::stdin().read_line(&mut input);

        if read_res.is_err() {
            return Err(
                Diagnostic::for_code(ErrorCode::IoError, "Failed to read input")
                    .maybe_with_span(span),
            );
        }

        let input_trimmed = input.trim();
        if input_trimmed.eq_ignore_ascii_case("q") {
            return Err(Diagnostic::for_code(
                ErrorCode::Cancelled,
                "Interactive selection cancelled",
            )
            .maybe_with_span(span));
        }

        match input_trimmed.parse::<usize>() {
            Ok(idx) if idx > 0 && idx <= displayed_count => candidates[idx - 1].clone(),
            _ => {
                return Err(
                    Diagnostic::for_code(ErrorCode::InvalidArgument, "Invalid selection")
                        .maybe_with_span(span),
                );
            }
        }
    } else {
        selected_path
    };

    let target = env.resolve_path(target_path);
    crate::utils::change_dir_and_update_caps(&target, env)?;
    let _ = log_frecency_visit(&target);

    drop(tx);
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fsh-frecency-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(frequency: f64, last_visited: u64) -> FrecencyEntry {
        FrecencyEntry {
            frequency,
            last_visited,
        }
    }

    fn cleanup(root: &Path) {
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_db_is_quarantined_not_destroyed() {
        let root = temp_root("corrupt");
        let path = root.join("frecency.db");
        std::fs::write(&path, b"{ not valid json").unwrap();

        let db = load_frecency_db(&path).unwrap();

        assert!(db.paths.is_empty());
        assert!(!path.exists(), "corrupt file should be moved aside");
        assert!(
            path.with_extension("db.corrupt").exists(),
            "the original data must be preserved for recovery"
        );
        cleanup(&root);
    }

    #[test]
    fn atomic_write_round_trips() {
        let root = temp_root("round");
        let path = root.join("frecency.db");
        let mut db = FrecencyDb::default();
        db.paths.insert(
            "/tmp/example".to_string(),
            FrecencyEntry {
                frequency: 2.0,
                last_visited: 42,
            },
        );

        write_frecency_db_atomic(&path, &db).unwrap();
        let loaded = load_frecency_db(&path).unwrap();

        assert_eq!(
            loaded.paths.get("/tmp/example").map(|e| e.frequency),
            Some(2.0)
        );
        cleanup(&root);
    }

    #[test]
    fn a_visit_that_no_longer_names_a_directory_is_never_offered() {
        let root = temp_root("ranking");
        let live = root.join("live");
        std::fs::create_dir_all(&live).unwrap();
        let file = root.join("not-a-directory");
        std::fs::write(&file, b"").unwrap();
        let now = unix_now();

        let mut db = FrecencyDb::default();
        // The dead visit outranks the live one on both frequency and recency.
        db.paths
            .insert(root.join("gone").display().to_string(), entry(100.0, now));
        db.paths
            .insert(file.display().to_string(), entry(50.0, now));
        db.paths.insert(live.display().to_string(), entry(1.0, now));

        let listed: Vec<String> = ranked_candidates(&db, &[], false, None, now)
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(listed, vec![live.display().to_string()]);
        assert!(
            ranked_candidates(&db, &["gone".to_string()], false, None, now).is_empty(),
            "a keyword that only a vanished directory matches finds nothing"
        );
        cleanup(&root);
    }

    #[test]
    fn a_slash_limits_matches_to_directories_below_the_current_one() {
        let root = temp_root("subdir");
        let parent = root.join("parent");
        let below = parent.join("child");
        let sibling = root.join("sibling");
        std::fs::create_dir_all(&below).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        let now = unix_now();

        let mut db = FrecencyDb::default();
        db.paths
            .insert(below.display().to_string(), entry(1.0, now));
        db.paths
            .insert(sibling.display().to_string(), entry(10.0, now));

        let below_parent: Vec<String> = ranked_candidates(&db, &[], true, Some(&parent), now)
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(below_parent, vec![below.display().to_string()]);

        let below_root: Vec<String> = ranked_candidates(&db, &[], true, Some(&root), now)
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            below_root,
            vec![sibling.display().to_string(), below.display().to_string()],
            "both are below the root, best-ranked first"
        );

        assert!(
            ranked_candidates(&db, &[], true, None, now).is_empty(),
            "without a directory to descend from nothing qualifies"
        );
        cleanup(&root);
    }

    #[test]
    fn capacity_keeps_the_best_ranked_directories() {
        let now = 1_700_000_000;
        let month = 30 * 86_400;
        let mut db = FrecencyDb::default();
        // A directory visited often a month ago still outranks one visited once
        // today, and the freshest one-offs are what the cap drops.
        db.paths.insert("/haunt".into(), entry(10.0, now - month));
        db.paths.insert("/today".into(), entry(1.0, now));
        db.paths.insert("/newer".into(), entry(1.0, now));
        db.paths.insert("/stale-a".into(), entry(1.0, now - month));
        db.paths.insert("/stale-b".into(), entry(1.0, now - month));
        db.paths.insert("/stale-c".into(), entry(1.0, now - month));

        trim_to_capacity(&mut db, now, 5, 3);

        let mut kept: Vec<&str> = db.paths.keys().map(String::as_str).collect();
        kept.sort_unstable();
        assert_eq!(kept, vec!["/haunt", "/newer", "/today"]);

        trim_to_capacity(&mut db, now, 3, 1);
        assert_eq!(db.paths.len(), 3, "a database at the cap loses nothing");
    }

    #[test]
    fn concurrent_writes_leave_one_readable_database() {
        let root = temp_root("concurrent");
        let path = root.join("frecency.db");
        let writers: Vec<_> = (0..16)
            .map(|index| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut db = FrecencyDb::default();
                    db.paths.insert(format!("/dir-{index}"), entry(1.0, index));
                    write_frecency_db_atomic(&path, &db).unwrap();
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }

        let db = load_frecency_db(&path).unwrap();
        assert_eq!(
            db.paths.len(),
            1,
            "one writer's snapshot survives whole; the others never truncate it"
        );
        let mut names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["frecency.db"], "no staging file is left behind");
        cleanup(&root);
    }
}
